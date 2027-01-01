# Änderungsprotokoll

Wichtige Änderungen, die neuesten zuerst. Die Deploy-Pipeline verweigert einen Release, solange der Abschnitt „Unreleased“ leer ist, und versieht ihn mit der veröffentlichten Version.

## Unreleased

<!-- release banner
title: Welches Modell passt zu welcher Rolle?
text: Sehen Sie das Orchestrierungs-Setup des Mixdog-Maintainers und eine Variante für ein einzelnes Abo.
picture: drawn:roles
alt: Lead gibt Arbeit an Worker, Reviewer und Websuche weiter, jede Rolle mit einem anderen Modell
open: blog:orchestration-models

title: Macht Mixdog Ihre KI dümmer?
text: Wie Mixdog vermeidet, dieselben Anweisungen und Logs neu zu lesen, ohne den Reasoning-Aufwand zu senken.
picture: drawn:reading
alt: Zwei Balken für dieselbe Aufgabe: Chat und Dateien immer wieder gelesen, und dieselben nur einmal gelesen
open: blog:does-mixdog-make-ai-dumber

title: Mixdog-Statistiken sind jetzt offen
text: Dank anonymer Datenspenden veröffentlichen wir jetzt echte KI-Coding-Statistiken für die Allgemeinheit.
picture: drawn:stats
alt: Kleine Teile mehrerer Menschen fügen sich zu einem gemeinsamen Diagramm zusammen
open: site:stats
-->

Mit diesem Update merkt sich das Komprimieren langer Unterhaltungen mehr vom bisherigen Gespräch, in Doctor gefundene Probleme lassen sich in einem Zug beheben, und das allmähliche Langsamerwerden der Desktop-App bei längerer Nutzung wurde behoben.

### Neue Funktionen

- **Direkt auf Karten antworten** — Auf Freigabe-, Shell- und Zugangsdaten-Karten können Sie jetzt ebenfalls eine eigene Antwort eingeben; Werte wie Token bleiben auch auf dem Smartphone in der Karte statt im Chat.
- **Breite der Unterhaltung** — Unter Einstellungen → Design können Sie für Unterhaltungen jetzt zwischen Standard, Breit und Volle Breite wählen (#711).
- **`localhost` auf dem Smartphone** — `localhost`-Seiten Ihres PCs öffnen sich jetzt direkt im Browser-Bereich des Smartphones. Seiten, die das Smartphone nicht darstellen kann, öffnen sich wie bisher als Ansicht des PC-Browsers.
- **Formeln in Sätzen und Tabellen** — `$...$` wird jetzt in Sätzen und Tabellen als Formel dargestellt. Preise wie `$10` und Variablen wie `$PATH` bleiben normaler Text (#712).
- **Beschädigte Unterhaltungen reparieren** — Über dem Eingabefeld erscheint jetzt ein Hinweis mit „Reparieren“, um alles bis zur beschädigten Stelle zu behalten, oder „In neuer Sitzung fortfahren“, wenn eine Reparatur nicht möglich ist (#702).
- **Doctor** — In Doctor (geöffnet über „Diagnose ausführen“ unter Einstellungen → System → Diagnose) gibt es jetzt für jedes gefundene Problem eine eigene Lösungsschaltfläche sowie „Alles beheben“ für automatisch behebbare Probleme.
- **Tägliche Modellanteile** — In Statistiken zeigt jetzt eine Kurve, wie sich die Anteile der fünf meistgenutzten Modelle Tag für Tag verändert haben.
- **Tutorial** — Die Einführung nach dem Onboarding auf dem PC führt jetzt Schritt für Schritt durch die wichtigsten Bereiche, und „Erneut anzeigen“ unter Einstellungen → Allgemein → Tutorial öffnet sie jederzeit erneut.

### Änderungen

- In Bot-Unterhaltungen zeigen Bots Beiträge, Kommentare und E-Mails, die sie über den Browser senden wollen, vor dem Senden vollständig auf einer Karte zum Bearbeiten an; Dateianhänge und Anmeldungen fragen nicht mehr nach.
- Auf dem Smartphone lassen sich jetzt auch große Dateien öffnen, Videos beim Laden direkt abspielen und spulen, und Office-Dateien aus Visualisieren als Original herunterladen.
- In Visualisieren werden Dateien jetzt als Original gespeichert, vergrößerte Bilder lassen sich per Ziehen verschieben und hohe Bilder öffnen in Bereichsbreite.
- Die Ansicht des PC-Browsers auf dem Smartphone wirkt jetzt schärfer und bewegt sich flüssiger.
- Statistiken unterstützt jetzt eigene Zeiträume bis zu 90 Tagen, und Leistung listet Modelle nach Reasoning-Aufwand auf.
- Der empfohlene Aufwand unter Statistiken nutzt jetzt immer die letzten 30 Tage und erscheint nur, wenn er das Limit deutlich schont.
- Die Seite „Sponsoren“ in den Einstellungen lädt aktuelle Sponsoren und Mitwirkende und zeigt offline die zuletzt geladene Liste an.
- Hintergrundbefehle wie Server markieren eine Unterhaltung nicht mehr als aktiv arbeitend, es sei denn, der Agent wartet auf sie.
- Unter Windows wird die App jetzt weniger langsam, wenn Builds oder Tests den gesamten Prozessor auslasten.
- Sehr lange Antworten und Unterhaltungen öffnen sich jetzt schneller, beginnend am Ende (#709).
- Nicht sichtbare Seiten, Videos und Visualisieren in der Desktop-App pausieren jetzt und verbrauchen weniger Arbeitsspeicher; Anrufe, Aufnahmen, laufendes Audio und Bild-in-Bild laufen weiter.
- Das App-Symbol kommt jetzt ohne silbernen Rand aus und wirkt in kleinen Größen klarer.
- Schaltflächen wurden angepasst: Unten auf dem Smartphone teilen sie sich die Breite, Hinzufügen-Schaltflächen in Listen zeigen ein Plus-Symbol, und Löschen/Entfernen nutzen roten Text sowie eine vollflächig rote Bestätigungsschaltfläche.
- Dropdowns auf dem PC passen sich jetzt der Breite ihres Texts an, statt sich über die ganze Spalte zu strecken, sodass der Pfeil direkt neben dem Text sitzt.
- Auf Tablets und PCs mit Touchscreen erscheinen Schaltflächen, die sonst nur per Maus sichtbar sind, nun bei Berührung – etwa zum Entfernen von Anhängen oder Öffnen und Verwerfen geänderter Dateien; die Branch-Liste in Quellcodeverwaltung erhält ein `⋯`-Menü.
- Die Modell-Schaltfläche auf PC und Smartphone zeigt ohne verbundenen Anbieter jetzt „Anbieter verbinden“ an. Ein Klick öffnet die Einstellungen unter Anbieter, und wenn Lead noch kein Modell hat, wird das zuerst gewählte sofort zugewiesen.
- Beim Senden mit einem nicht mehr verfügbaren Modell auf PC und Smartphone öffnet sich jetzt die Modellauswahl statt einer Fehlermeldung, und Ihr eingegebener Text bleibt erhalten.
- Nachrichten aus einer anderen Sitzung oder von einem Bot zeigen den Namen des Absenders jetzt als Tag über der Nachricht; ein Tippen darauf öffnet diese Unterhaltung.
- Bilder und Videos, die ein Agent gemeinsam startet, melden sich erst einmalig zurück, wenn alle fertig sind, und sparen so Token; jedes Ergebnis erscheint dennoch sofort nach Fertigstellung.
- Das Komprimieren langer Unterhaltungen behält jetzt mehr vom bisherigen Gespräch im Gedächtnis. Wer ein leichteres Modell als Maintainer wählt, hält die Komprimierungskosten niedrig.
- Standardanweisungen und Tool-Beschreibungen sind jetzt kürzer und sparen in jeder Unterhaltung Token.
- In Visualisieren auf dem Smartphone wählt ein Tippen eine Option aus und ein erneutes Tippen hebt die Auswahl wieder auf.
- Die Onboarding-Seite zeigt jetzt ChatGPT, Claude, Antigravity und Grok ganz oben und klappt die übrigen ein. Sobald einer verbunden ist, können Sie direkt dort das Modell für Unterhaltungen wählen.
- Die automatische Worktree-Bereinigung entfernt jetzt auch Worktrees mit ungesicherten Änderungen oder nicht zusammengeführten Commits, sichert sie zuvor und stellt sie beim erneuten Öffnen der Unterhaltung genau so wieder her.
- Auf dem Smartphone oder in einem schmalen Fenster kehrt ein Klick auf „Fertig“ nach einem an den Browser übergebenen Schritt direkt zur Unterhaltung zurück.
- Auf Bestätigungskarten für Texte, die ein Bot über den Browser senden will, wird bei zu langen Inhalten jetzt angezeigt, wie viele Zeichen ausgeblendet sind.
- Bots können jetzt dem Bot antworten oder Rückfragen stellen, der ihnen die Aufgabe gab, und der Standardwert für das Limit für Bot-Übergaben steigt von 3 auf 10. Selbst festgelegte Werte bleiben erhalten (#553).

### Fehlerbehebungen

- Durch ein Electron-Update wurde eine bekannte Sicherheitslücke beim Lesen von JSON behoben (CVE-2026-143945).
- Mixdog schloss sich von selbst, wenn eine Seite wie ein Anmelde-Popup geschlossen wurde, während ein Agent den App-Browser nutzte (#676).
- Projekte auf einem verbundenen Netzlaufwerk wie `P:` wurden mit ihrem `\\server`-Pfad gespeichert, ließen sich dadurch nicht mehr finden und brachten Builds zum Scheitern (#713).
- Bei Neustarts oder Abstürzen mitten in der Arbeit gingen Berichte von Agenten oder Hintergrundaufgaben verloren und Antworten, die auf einen Befehl warteten, liefen nicht weiter; abgebrochene Antworten zeigen jetzt die Abbruchstelle, und Berichte werden nach dem Neustart nachgeliefert.
- Die Leseposition sprang beim Öffnen eines Chats, beim Einklappen von Tool-Aufrufen, beim Laden von Bildern oder während einer laufenden Antwort.
- Ablehnungen wegen Ratenlimits führten zu wiederholten oder falschen Fehlern und blockierten andere Modelle; das betroffene Konto oder Modell pausiert jetzt, bis das Limit zurückgesetzt wird.
- Antworten von Antigravity schlugen fehl, wenn während seiner Arbeit eine Nachricht gesendet wurde.
- Das Terminal einer Unterhaltung öffnete sich in einem anderen Ordner als ihrem Arbeitsordner.
- Die Ansicht des PC-Browsers auf dem Smartphone wechselte von Video zu Standbildern oder zeigte die vorherige Seite an.
- Auf dem Smartphone öffneten sich Dropdown- und Menüschaltflächen, sobald man auf ihnen zu scrollen begann; jetzt öffnen sie sich nur noch per Tippen (#717).
- Versehentliches Tippen auf Smartphones, Tablets und PCs mit Touchscreen löste ausgeblendete Schaltflächen aus oder brach eine laufende Studio-Aufgabe ab.
- Einige Pläne fehlten in den Statistiken und manche Arbeiten wurden doppelt gezählt.
- In „Sitzung abzweigen“ zeigte die Modellauswahl keine Modelle an und ließ keine Auswahl zu, und beim Wählen eines Agenten-Modells dehnte sie sich über das gesamte Fenster aus.
- Von Dreamina abgelehnte Bilder blieben aktiv und blockierten weitere; sie enden jetzt mit dem Grund von Dreamina als fehlgeschlagen, und neue Anfragen pausieren kurz.
- Updates schlugen fehl, weil die alte Version sich noch beendete, unter anderem unter Linux nach einer Änderung der Systemzeit und auf stark ausgelasteten Remote-Servern.
- Hinweise über dem Eingabefeld auf dem Smartphone – etwa zum Nutzungslimit – schwebten mit einem Abstand darüber, statt direkt anzuliegen.
- Nachrichten, die gesendet wurden, während ein Agent arbeitete, wurden nicht im Speicher gesichert, und komprimierte oder unterbrochene Unterhaltungen fehlten in der Unterhaltungssuche.
- Anweisungen, die mitten in einer Unterhaltung bearbeitet wurden, griffen in dieser Unterhaltung nicht.
- Seiten im Seitenbereich nahmen dem Eingabefeld den Fokus weg.
- Wenn ein Agent Text in großen Dokumenten oder Tabellen ersetzte, dauerte das mehrere Minuten.
- E-Mail-Bestätigungskarten zeigten Blindkopie (Bcc) nicht an, und ein Umschalt-Klick zum Abwählen eines Bereichs in der Speicherbereinigung wählte stattdessen genau diesen Bereich aus (#722).
- Das Löschen von PDF-Seiten, das Ersetzen von Text in Word oder Excel und der PDF-Export mit LibreOffice konnten andere Inhalte oder Dateien verändern (#722).
- `mixdog exec` blieb nach seiner Antwort bis zu einer Stunde geöffnet, wenn ein von ihm gestarteter Server noch lief; es beendet sich jetzt sofort und lässt den Server weiterlaufen.
- Programme, die Mixdog für Sie geöffnet hat, schlossen sich unter Windows nach wenigen Minuten von selbst oder beendeten sich unter Windows und Linux mit, wenn Mixdog beendet oder aktualisiert wurde (#726).
- Programme aus beendeten Befehlen schlossen sich und von einem Agenten gestartete Server stoppten bei der nächsten Ausgabe, wenn Mixdog beendet oder aktualisiert wurde; noch laufende Befehle werden weiterhin beendet.
- Wenn mehrere Freigabekarten warteten, brach die Verbindung des PC-Fensters oder Smartphones wiederholt ab.
- Das Ergebnis einer Unterhaltungskomprimierung ging verloren, wenn das Speichern im selben Moment kurz fehlschlug.
- `mixdog exec` ließ gelegentlich temporäre Ordner zurück.
- Tippen, Scrollen und Öffnen von Chats in der Desktop-App wurden nach längerer Nutzung oder dem Durchblättern vieler Studio-Bilder allmählich langsamer.
- Das Fenster der Desktop-App konnte plötzlich leer werden und neu laden, wenn man häufig zwischen Unterhaltungen mit geöffneter Visualisieren-Seite wechselte.
- Wenn ein Zeitplan oder Webhook startete, während ein Bot antwortete, erschien interner Text über dem Eingabefeld; jetzt steht dort sein eigener Name, und ein Abbruch beendet ihn sofort.
- Ein wartender Zeitplan oder Webhook lief nach einem Neustart der App mit weitergehenden Berechtigungen als vorgesehen.
- Ein noch arbeitender Bot blieb beim Limit für Bot-Übergaben blockiert, selbst wenn Sie in der ursprünglichen Unterhaltung geantwortet hatten; Ihre weitergeleitete Antwort lässt ihn jetzt fortfahren (#728).
- Wenn ein Zeitplan oder Webhook einen Bot veranlasste, Arbeit an einen anderen Bot weiterzugeben, kam das Ergebnis nie zurück (#529).
- Im Pull-Request-Tab konnten neuere Commits als die auf dem Bildschirm angezeigten genehmigt oder zusammengeführt werden.
- Beim Schließen eines Datei-Tabs, der seit dem Neustart noch nicht geöffnet wurde, schloss er sich ohne Rückfrage zu ungespeicherten Änderungen oder speicherte selbst nach einem Klick auf „Speichern“ nicht.
- Beim Wechseln zwischen Unterhaltungen oder geteilten Bereichen konnten Text auf einer Karte oder die Leseposition verloren gehen.

## v1.5.10 - 2026-12-28

<!-- release banner
title: Ihr eigenes Eingabefeld
text: Zeigen Sie nur die Schaltflächen und Infos an, die Sie am häufigsten brauchen.
picture: drawn:composer
alt: Das Nutzung-Element wird in das Eingabefeld gezogen
open: settings:composer

title: Flexible Bereiche
text: Sehen Sie Bereiche wie Dateien und Nutzung gemeinsam auf einen Blick.
picture: drawn:panels
alt: Der Bereich Terminal wird unter den Bereich Dateien gezogen
open: panel:files

title: Modus für separate Fenster
text: Geben Sie Chats oder dem Terminal ein eigenes Fenster – auch auf einem anderen Monitor.
picture: drawn:windows
alt: Ein Unterhaltungs-Tab wird aus dem Hauptfenster in ein eigenes Fenster gezogen
open: window:conversation
-->

Mit dieser Version passen Sie das Eingabefeld und das linke Menü auf PC und Smartphone frei an, öffnen Unterhaltungen und Werkzeuge in separaten Fenstern und klappen die Tool-Nutzung in einer einzigen Zeile über der Antwort zusammen.

### Neue Funktionen

- **Antwortansicht** — Unter Einstellungen → Allgemein → Antwortansicht können Sie jetzt zwischen „Vollständig“ (Standard) und „Kompakt“ wählen. Bei „Vollständig“ steht über jedem Textabschnitt eine Arbeitszeile; „Kompakt“ zeigt eine einzige Zeile über dem neuesten Text für das, was gerade passiert. Ein Klick auf eine Zeile öffnet die Arbeitsschritte darunter.
- **Reasoning-Anzeige** — Sie können jetzt das Reasoning eines Modells lesen, sofern der Anbieter es teilt. Während das Modell nachdenkt, zeigt die Zeile dies samt benötigter Zeit an; ein Klick darauf öffnet das Reasoning.
- **Speicher** — Unter Einstellungen → Speicher sehen Sie, was Speicherplatz belegt, prüfen vorab die zu löschenden Einträge und entfernen sie einzeln oder über „Alles aufräumen“. Bei knappem freiem Speicherplatz pausieren außerdem neue Downloads sowie die Bild- und Videoerstellung.
- **Statistiken** — Das neue Fenster „Statistiken“ vergleicht die von Nutzern verwendeten Modelle, Abonnements und Erweiterungen sowie die Modellleistung an einem einzelnen Tag oder im Zeitverlauf. Es öffnet sich für Teilnehmer, was ein Pop-up einmalig abfragt; bei Zustimmung werden Ihre letzten 30 Tage einbezogen. Erfasst werden nur Nutzungszahlen – niemals persönliche Daten oder Inhalte von Chats, Code oder Dateien – und die Werte aller Teilnehmer werden für die App und eine öffentliche Webseite zusammengefasst. Sie können die Teilnahme jederzeit unter Einstellungen → Allgemein ausschalten; Verbindungszahlen und App-Version werden unabhängig davon gezählt.
- **Eingabefeld-Layout** — Für PC und Smartphone sowie für „Neue Aufgabe“ und laufende Chats gibt es jetzt getrennte Layouts für das Eingabefeld. Wählen Sie unter Einstellungen → Eingabefeld aus Nutzung, Kontext, Uhrzeit, Projekt, Andere Unterhaltungen, PR, Ergebnisse, Zeitpläne und Studio; jedes Element öffnet sich direkt über dem Eingabefeld.
- **Modus für separate Fenster** — Unterhaltungen, Terminal, Browser, Visualisieren, Studio und Einstellungen lassen sich jetzt in eigenen Fenstern öffnen – auch auf einem anderen Monitor. Ziehen Sie einen Tab oder Bereichstitel zum Öffnen heraus und zum Zurückholen wieder hinein; das Schließen eines abgelösten Terminal-Fensters beendet das Terminal (#420).
- **Flexible Bereiche** — Bereiche wie „Dateien“ und „Nutzung“ lassen sich durch Ziehen ihrer Symbole oder Titel in Seitenleisten und geteilten Ansichten stapeln, neu anordnen und ablösen.
- **Anordnung des linken Menüs** — Auf PC und Smartphone lassen sich Einträge im linken Hauptmenü sowie „Nutzung“ jetzt per Ziehen neu anordnen oder unter „Mehr“ ausblenden und wieder hervorholen. Über „Standardanordnung wiederherstellen“ im Menü „Mehr“ kehren Sie zur ursprünglichen Anordnung zurück.
- **Hangul-Dokumente** — `.hwp`- und `.hwpx`-Dateien lassen sich jetzt lesen, in Feldern und Tabellenzellen ausfüllen, bearbeiten und speichern. Verteilungsdokumente sind schreibgeschützt; passwort- oder DRM-geschützte Dateien werden nicht unterstützt (#463, #391).
- **Dateilinks öffnen** — Sie können jetzt wählen, ob Dateilinks in Mixdog oder in Ihrer Standard-App geöffnet werden. Einmal gewählt, öffnen sich weitere Links direkt dort; ausführbare Dateien fragen weiterhin zuerst nach.
- **Große Dateien und Medien** — PDFs mit mehr als 10 Seiten, große Textdateien und ZIP-Archive werden jetzt abschnittsweise gelesen, sobald das Modell sie braucht. Kompatible Modelle akzeptieren zudem Audio- und Videodateien unter 20 MB, und Smartphones können nun alle Dateitypen senden, die auch am PC unterstützt werden (#538, #354).
- **Aus einer Nachricht abzweigen** — Mit „Ab hier abzweigen“ lässt sich ab jeder beliebigen Nachricht eine neue Sitzung beginnen, ausgenommen Bot-Chats und Räume (#685, #698, thanks @aerosmissive-design).
- **Zitieren und kopieren** — Über „Zitat“ und „Ohne Formatierung kopieren“ im Nachrichtenmenü zitieren Sie eine ganze Antwort oder kopieren sie als reinen Text.
- **Automatisches Reasoning** — Die Schwierigkeit einer Anfrage lässt sich jetzt mit einem verbundenen Modell oder einer eigenen API-Adresse als Bewertungsmodell einschätzen (#489).
- **Ruhende Bot-Chats** — Über „In Ruhephasen vorab komprimieren“ unter Einstellungen → Bots (standardmäßig aktiv) werden ruhende Bot-Chats schon vor Ihrer nächsten Antwort zusammengefasst.
- **Gespeicherte PCs entfernen** — Mit „Vergessen“ entfernen Sie gespeicherte PCs aus der PC-Liste auf dem Smartphone. Android blendet Benachrichtigungen vergessener PCs aus; auf dem iPhone erscheinen sie lautlos und ohne Inhalt in der Mitteilungszentrale (#687).

### Änderungen

- Terminalbefehle, die auf eine Eingabe warten (wie `sudo`, Passwörter oder `y/n`), zeigen jetzt über dem Eingabefeld eine Karte an, die erklärt, welche Eingabe warum nötig ist, sodass Sie direkt antworten können. Wenn nicht sicher ist, ob ein Befehl auf Eingabe wartet, erscheint zuerst ein Hinweis über dem Eingabefeld, den Sie zum Antworten anklicken können.
- Updates mit neuen Funktionen öffnen nach der Aktualisierung einmalig ein kleines Pop-up mit den wichtigsten Neuerungen.
- Pop-ups, Eingabefelder, Kontrollkästchen und Schaltflächen teilen sich jetzt auf PC und Smartphone ein einheitliches Erscheinungsbild.
- Befehlszeilen, -karten und -listen beschreiben jetzt in Ihrer Sprache, was ein Befehl tut, statt den Rohbefehl anzuzeigen. Freigabeanfragen zeigen weiterhin wie gewohnt den Rohbefehl.
- Freigabekarten fragen jetzt in klaren Worten nach und zeigen zuerst den Befehl oder Inhalt an. Neben „Ablehnen“ und „Einmal zulassen“ erscheint je nach Anfrage höchstens eine Schaltfläche zum dauerhaften Erlauben wie „Für diese Unterhaltung erlauben“; unumkehrbare Aktionen werden nicht hervorgehoben.
- PC-Sitzungen öffnen standardmäßig im Modus „Einzelner Tab“, um Arbeitsspeicher zu sparen; unter Einstellungen → Anzeige → Sitzungs-Tabs wechseln Sie zurück zu „Mehrere Tabs“.
- Erneut geöffnete Unterhaltungen laden zuerst die sichtbaren Nachrichten, und die Smartphone-App zeigt während des Verbindens mit dem PC sofort die lokal verschlüsselt gespeicherte letzte Unterhaltung samt Chatliste an.
- Bei lang laufenden Befehlen schaut der Agent ab und zu nach dem Stand und bleibt still, solange es nichts zu berichten gibt. Die Hintergrundliste zeigt Befehle erst nach 5 Sekunden an. Ist ein Hintergrundbefehl oder Agent fertig, wird das Ergebnis einmal kurz in der Unterhaltung gemeldet, um weniger Ihres Kontingents zu verbrauchen.
- Lange Befehlsausgaben, umfangreiche Suchergebnisse und ältere Bilder verbrauchen weniger Ihres Kontingents, behalten aber Fehler und Endergebnisse bei.
- Nach dem Komprimieren einer Unterhaltung werden zuletzt bearbeitete Dateien und Skills jetzt automatisch neu geladen, sodass die Arbeit ohne erneutes Einlesen weitergeht. Zudem wurde die Wartezeit für lange Zusammenfassungen auf bis zu 10 Minuten verlängert, damit das Komprimieren seltener abbricht.
- Lange Unterhaltungen laufen jetzt weiter, während ihre Zusammenfassung erstellt wird, statt dafür anzuhalten und zu warten. Ist eine Unterhaltung nahe an der eigenen Grenze des Modells, kann sie weiterhin kurz warten.
- Im Bereich „Kontext“ entsprechen die Token-Werte je Abschnitt – sofern unterstützt – näher dem tatsächlichen Verbrauch und zeigen kein Näherungszeichen mehr vor den Zahlen; zudem wurden Abstände und Fußzeile des Kontext-Fensters aufgeräumt.
- Die Bezeichnung für zu Listenpreisen berechnete Beträge wurde in der gesamten App einheitlich auf „API-Wert“ umgestellt.
- Die Liste „Nutzung“ und Einstellungen → Anbieter teilen sich jetzt eine eigene Anbieterreihenfolge; ziehen Sie Anbieternamen zum Umsortieren.
- Die automatische Skill-Auswahl liest jetzt bis zu 250 statt 100 Zeichen der Beschreibung jedes Skills (#570).
- Studio auf dem Smartphone ist jetzt wie eine Unterhaltung aufgebaut, sammelt Werkzeuge für Größe, Auswahl und Aufräumen oben und zeigt große Bilder scharf statt unscharf an.
- Im Branch-Menü von „Neue Aufgabe“ gibt es jetzt das Kontrollkästchen „Neuer Worktree“, sodass nur bei Auswahl oder auf Wunsch ein von der Unterhaltung und ihren Agenten gemeinsam genutzter Worktree mit lesbarem Zwei-Wort-Namen angelegt wird, während ungenutzte Worktrees eingeklappt bleiben.
- Die Worktree-Bereinigung richtet sich jetzt danach, wann ein Ordner zuletzt genutzt wurde, löscht unter Einstellungen → Worktrees mehrere Worktrees auf einmal und überspringt laufende Worktrees.
- Streamende Antworten gleiten jetzt sanft nach oben, während neue Wörter weich eingeblendet werden, wiederkehrende Animationen wie Ladekreise laufen flüssig und Tool-Zeilen öffnen und schließen sich in einem Zug.
- Nachrichten zeigen die Sendezeit jetzt beim Überfahren mit der Maus neben ihren Schaltflächen und auf Smartphones dauerhaft an.

### Fehlerbehebungen

- In der geteilten Ansicht und während einer laufenden Antwort reagierte das Tippen im Eingabefeld träge, einschließlich koreanischer und japanischer Eingaben.
- Bei längeren Aufgaben wurden erledigte Schritte in der Aufgabenliste nicht rechtzeitig abgehakt, und von einem Agenten erledigte Schritte konnten als offen gemeldet werden; beides ist nun behoben, sodass die Liste dem tatsächlichen Fortschritt folgt.
- Die Abschlussanzeige für Agenten verschwand und tauchte wieder auf.
- „Visualisieren“ ließ sich nicht mehr öffnen, nachdem die App lange gelaufen war.
- Erinnerungen aus gelöschten Unterhaltungen blieben erhalten, sensible Werte erschienen in Ausgaben, und bei wiederholter Dokumentbearbeitung oder gemeinsam genutzten Terminal-Tabs verhielt sich die App uneinheitlich (#702).
- Beim Beenden oder Aktualisieren der App gingen wartende Nachrichten in der Warteschlange verloren und ein aktives Ziel pausierte; beides läuft nach dem Neustart jetzt weiter (#705).
- Beim Zurückholen gesendeter Nachrichten ins Eingabefeld gingen gleichnamige Anhänge verloren oder Bilddetails mischten sich in den Text.
- In langen Unterhaltungen zeigte der Bereich „Änderungen“ selbst bei gerade geänderten kleinen Dateien die Meldung „Diese Datei ist zu groß, um hier angezeigt zu werden.“ an.
- In der Liste „Kontext“ erschien kurz ein Eintrag mit 0,0 % und verschwand wieder, sodass eine leere Lücke zurückblieb.
- Einträge, die auf dem Smartphone unter Bots, Projekte, Zeitpläne, Webhooks oder Skills erstellt, bearbeitet oder gelöscht wurden, erschienen am PC (und umgekehrt) erst nach erneutem Öffnen der Ansicht; Änderungen sind jetzt sofort sichtbar.
- Dropdown-Listen im integrierten Browser ließen sich nicht öffnen oder auswählen, in die Adressleiste eingegebene `localhost`- oder IP-Adressen luden nicht, weil sie über `https` geöffnet wurden, und die Smartphone-Anzeige hakte bei langsamer Verbindung oder zeigte nach einem Tab-Wechsel weiter die vorherige Seite.
- Unterhaltungen brachen mit einem Fehler ab, wenn mitten im Chat Anbieter, Konto oder Modell gewechselt wurden.
- OpenAI-API-Schlüssel nicht verifizierter Organisationen schlugen bei Reasoning-Modellen fehl, und eigene Anbieter mit Googles OpenAI-kompatiblem Endpunkt scheiterten, sobald ein Gemini-Modell ein Tool nutzte.
- Einige API-Wert-Beträge wurden falsch berechnet, darunter Websuchen, Audioeingaben, Schnellmodus, lange Grok-Fast-Anfragen und mit einem ChatGPT-Abo erstellte Bilder. Nachweislich falsche frühere Beträge – wie doppelt gezählte Websuchen oder ein falscher Tarif – werden ebenfalls einmalig korrigiert.
- Im hellen Smartphone-Design waren Terminal-Tasten unlesbar, und das dunkle Design wurde nicht auf das Smartphone-Eingabefeld angewendet.
- Beim Ändern der Fenstergröße, beim Senden einer Nachricht, wenn ein Tool startete oder endete oder ein Durchgang abschloss, sprang die Position in der Unterhaltung, und auch nach dem Hochscrollen bewegte sich die Ansicht weiter.
- In einem schmalen Fenster wurde die rechte Seite der Sitzungsliste abgeschnitten.
- Google Antigravity blockierte Gemini-Modelle nach dem Auffüllen des Nutzungslimits teilweise mehrere Tage lang (#700).
- „Neue Aufgabe“ lehnte die erste Nachricht mit dem Hinweis ab, es sei kein Modell gewählt, obwohl eines angezeigt wurde, wenn kein Hauptmodell gespeichert war.
- Claude Opus 5.6 bot einen nicht unterstützten Schnellmodus an; wegen des Schnellmodus abgelehnte Anfragen werden jetzt mit normaler Geschwindigkeit wiederholt (#696).
- Bei der Rückkehr zur Smartphone-App blieben über dem Eingabefeld leere Lücken, wo Branch oder Dateien stehen sollten; durch Verbindungsabbruch unterbrochene Lesevorgänge werden jetzt wiederholt, statt Fehler anzuzeigen.
- „Visualisieren“ auf Smartphones ließ sich nicht öffnen, während der PC Änderungen berechnete, überdeckte nach Abschluss einer Antwort einen anderen geöffneten Seitenbereich oder zeigte auf der Visualisieren-Karte in Smartphone-Unterhaltungen weder Bild noch Version an.
- Auf dem Smartphone ließ sich „Markdown-Standardansicht“ unter Einstellungen → Allgemein nicht ändern.
- Ein am Ende stehendes Terminal rutschte beim Ändern von Größe oder Zoom nach oben, und unter Windows überlappte eingegebener Text den Ordnerpfad am Zeilenanfang, nachdem ein Terminal an eine schmalere Stelle verschoben oder in der Breite geändert worden war.
- Unter Windows stürzte die App nach längerer Bildverarbeitung ab (#699), und der Hintergrundprozess beendete sich, wenn Windows Speicher für einen neuen Thread verweigerte.
- Unter macOS 15 stürzte der Hintergrundprozess beim Start ab, und Antworten ignorierten die bevorzugte macOS-Sprache – auch beim Start über das Dock (#695).
- „Zeitpläne“ zeigte für einen frisch gespeicherten Zeitplan nicht die nächste Ausführungszeit an, Commit-Zeiten im Verlauf der Quellcodeverwaltung erschienen immer auf Englisch, und koreanische Partikeln passten nicht zur Aussprache englischer Namen davor.
- Nur lesende `gh api`-Befehle, deren Ausgabe an ein anderes Programm weitergeleitet wurde, fragten nach einer Löschfreigabe (#697).
- Aus HTML erstellte Word-Dokumente hinterließen eine Prüf-PDF im selben Ordner, und unter anderem Namen gespeicherte bearbeitete Dokumente ließen dort eine Arbeitskopie zurück (#338).
- Agenten, die in einer eigenen Arbeitskopie des Projekts arbeiten, starteten nicht, wenn sich dessen Abhängigkeiten nicht installieren ließen.
- Bereits beendete Agenten blockierten das Entfernen von Worktrees.
- Bei aktivem Computer Use und voll ausgelastetem Prozessor ruckelte der Mauszeiger.
- Die Cache-Trefferquote zeigte 100 % an, obwohl ein Teil des Prompts nicht aus dem Cache stammte.
- Nach dem Eintreffen eines Hintergrundergebnisses wurde eine fertige Antwort erneut angefordert oder endete mit einem einzelnen Punkt.
- In der Modellverwaltung ausgeblendete Modelle erschienen weiterhin in den Modellauswahlen des Bereichs Workflows (#710, thanks @Clyde0909).
- Nach der Behebung eines Speicherfehlers wurde die nächste Freigabe weiterhin mit dem alten Speicherfehler abgebrochen (#707, thanks @22nsuk).

## v1.5.9 - 2026-12-24

Diese Version ermöglicht es, sich während der Arbeit eines Agenten direkt in der App bei Websites anzumelden, hält Chats und Bereiche beim Eintreffen neuer Inhalte ruhig und öffnet große Seiten auf Smartphones in etwa einer Sekunde.

### Neue Funktionen

- **In der App anmelden** — Wenn ein Agent darum bittet, können Sie sich jetzt direkt im Browser-Bereich der App anmelden: Melden Sie sich auf der Seite an und klicken Sie auf „Fertig“, damit die Aufgabe weiterläuft. Sie können auch ein gespeichertes Konto wählen oder eines in der Karte eingeben und die Anmeldung vom Smartphone oder für einen entfernt verbundenen PC abschließen (#680).
- **Nachrichtenliste** — Neben Desktop-Chats gibt es jetzt eine Liste Ihrer eigenen Nachrichten. Klicken Sie einen Eintrag an oder drücken Sie `Alt+Up`/`Alt+Down` (`Cmd+Option+Up`/`Cmd+Option+Down` unter macOS), um direkt dorthin zu springen (#600).
- **Neue Aufgaben benennen** — Eine „Neue Aufgabe“ lässt sich jetzt schon vor der ersten Nachricht über das Tab-Menü oder die Kopfzeile auf Desktop und Smartphones benennen (#671, #674, thanks @Lahai-Roi).
- **Harness-Bearbeitung über Mixy** — Sie können Mixy jetzt bitten, Anweisungen der Harness-Konfiguration sowie Mixys eigene Anweisungen und Persönlichkeit zu lesen und zu bearbeiten (#673).
- **Automatische Modelllisten** — Modelllisten werden jetzt automatisch aktualisiert, sodass neue Modelle ohne Neustart in geöffneten Auswahlmenüs erscheinen.

### Änderungen

- Von einem Bot gestartete Aufgabensitzungen melden sich jetzt nur noch einmal zurück, sobald alle Hintergrundbefehle für diese Anfrage abgeschlossen sind (#640, #681).
- Die To-do-Liste enthält jetzt nur noch die für die aktuelle Anfrage nötigen Schritte – höchstens 12.
- Das Erstellen von Bildern, Videos, Sprache und Musik läuft weiter, wenn Sie eine weitere Nachricht senden; das Ergebnis erscheint im Chat, sobald es fertig ist.
- Große Seiten und Visualisierungen zeigen auf Smartphones zuerst den Anfang an, während der Rest nachlädt (5 MB bei 4 Mbps: ~0.5 s statt 9 s).
- Die Smartphone-App öffnet ihre gespeicherte Seite sofort, zeigt die Unterhaltung vor der Chatliste an und lädt weniger Dateien für den ersten Bildschirm.
- Die Smartphone-App wechselt erst auf eine neue Version, wenn Sie auf „Aktualisieren“ tippen, statt sich selbstständig neu zu laden.
- Die Ansicht des PC-Bildschirms oder des integrierten Browsers vom Smartphone aus bleibt auch bei langsamen Verbindungen aktuell und stoppt, sobald Sie die Ansicht verlassen.
- Freigaben, Tippen und „Stopp“ bleiben auf Smartphones auch während der Übertragung großer Dateien reaktionsschnell.
- Bei langen Antworten, beim Tippen, beim Wechseln von Chats und beim Ziehen von Trennlinien wird seltener neu gezeichnet, sodass die Anzeige flüssiger wirkt.
- Multi-Agenten-Läufe beanspruchen weniger Prozessorzeit und vermeiden es, ganze lange Unterhaltungen sowie die Agenten- und Befehlslisten jede Sekunde neu zu zeichnen.
- Nach 30 Sekunden ohne Ausgabe zeigt der Chat-Status jetzt „Denkt noch nach“ statt „Keine neue Antwort“.
- Antworten ohne Tool-Nutzung zeigen nur noch die Zeit und „Kopieren“. Außerdem wurden Hintergrundrahmen von Symbolschaltflächen in Zielkarten, der Smartphone-Kopplung, den Server-Ports und im Studio entfernt.
- Wenn „Automatische Anmeldung“ ausgeschaltet ist, fragen Agenten jetzt zuerst nach, statt gespeicherte Konten eigenständig zu verwenden.
- Der automatische Chrome-Import überschreibt keine Anmeldungen mehr, die Sie direkt in der App vorgenommen haben.
- „PC-Zugriff“, mit dem Administrator-Aufforderungen vom Smartphone aus bearbeitet werden, lässt sich nicht mehr neu aktivieren. Auf PCs, auf denen er bereits aktiv ist, funktioniert er weiterhin.
- Im Bereich „Nutzung“ wird das aktuell verwendete Konto jetzt ganz oben aufgeführt (#686).
- Smartphone-Verbindungen, die über einen Relay-Server starten, wechseln jetzt automatisch auf eine direkte Verbindung, sobald diese verfügbar ist.
- Studio zählt gleichzeitig laufende Aufträge jetzt getrennt je Anbieter: bis zu 10 bei Dreamina, 8 bei OpenAI, Gemini, xAI und NanoGPT sowie 4 bei anderen Anbietern.
- In Bot-Chats stehen „Kopieren“, „Abbrechen“, „Jetzt senden“ und die Uhrzeit jetzt in einer Zeile unter Ihren gesendeten Nachrichten; der Name des sendenden Geräts wird in keiner Unterhaltung mehr angezeigt.
- Unterhaltungen zeichnen beim Eintreffen einer Antwort oder beim Ausführen eines Tools nur noch die geänderten Zeilen neu, sodass lange Unterhaltungen die App weniger belasten.
- Bewegte Visualisierungen werden getrennt vom App-Fenster gezeichnet, sodass das Tippen daneben nicht mehr ruckelt.

### Fehlerbehebungen

- Chats, Seitenleiste, Tab-Titel, Dateivorschauen, „Änderungen“ und Einstellungen sprangen, wenn Inhalte eintrafen oder Bereiche ihre Größe änderten.
- Im Dateieditor wurden Dateien durch Rückgängigmachen und anschließendes Wiederherstellen beschädigt, nachdem sie mit anderen Zeilenenden neu vom Datenträger geladen worden waren.
- Beim Eingeben von Koreanisch wackelte der Text im Eingabefeld auf und ab (#679).
- Die OAuth-Nutzungsanzeige blieb beim Nachtragen fehlender Kosten hängen und zeigte veraltete Anbieterlimits. Bei Fehlern erscheint jetzt eine Meldung mit „Erneut versuchen“, statt dauerhaft im Ladezustand zu hängen.
- Der PC wechselte trotz laufender Arbeit in den Energiesparmodus, und die Taskleiste blinkte nicht, wenn eine Antwort im Hintergrund abgeschlossen war.
- Der integrierte Browser ließ die App auf Seiten mit endloser Konsolenausgabe einfrieren und beim Schließen eines Tabs oder Pop-ups abstürzen (#672, #676).
- In der macOS-Titelleiste lag die Host-Auswahl hinter den Fensterschaltflächen (#677).
- Aufgeklappte Faltgeräte blieben im Smartphone-Layout und verloren die gespeicherte Seitenleiste (#670).
- Wenn eine Aufgabe eine Anfrage aus einer anderen Sitzung abschloss, erschienen doppelte Benachrichtigungen (#675).
- Fortschrittsmeldungen zwischen Tool-Aufrufen bei Claude Opus 5.5 und 5.6 sowie Antworten auf Nachrichten, die während laufender Arbeit von Mixdog gesendet wurden, blieben verborgen, statt im Chat zu erscheinen. Sie sind jetzt während des Durchgangs, danach, beim erneuten Öffnen des Chats und beim Kopieren einer Antwort sichtbar bzw. enthalten.
- Modelle erwähnten während der Arbeit in ihren Antworten wiederholt die automatische Erinnerung an die To-do-Liste.
- Externe (ACP-)Agenten blieben bei einer am Ende eines Durchgangs gesendeten Nachricht hängen und schlossen Tool-Karten, ohne sie zu speichern (#670).
- `gh`-Befehle, die auf GitHub kommentieren, prüfen, zusammenführen oder löschen, umgingen die Freigabeprüfung – auch wenn sie in Anführungszeichen oder Escape-Sequenzen verpackt waren (#670).
- Das Speichern und Durchsuchen von Erinnerungen lief in eine Zeitüberschreitung, während das lokale Speichermodell ausgelastet war.
- Ein während der ersten Antwort vergebener Chat-Name wurde vom automatischen Titel überschrieben (#670).
- Die Komprimierung wandte nach dem Beginn eines neuen Durchgangs eine veraltete Zusammenfassung an oder schlug bei einer sehr großen Nachricht fehl (#670).
- Der Wechsel auf ein Ersatzmodell blieb hängen, wenn bei einem Konto das Kontingent erschöpft und ein anderes abgemeldet war (#670).
- Der Abbruch eines Hintergrundbefehls wurde bereits als bestätigt angezeigt, bevor der Befehl tatsächlich beendet war (#670).
- Auf einem stark ausgelasteten PC liefen MCP-Tool-Aufrufe in eine Zeitüberschreitung, obwohl die Antwort bereits eingetroffen war.
- Ziele stoppten statt fortzufahren, wenn ein Hintergrundbefehl nach einem Rückgängigmachen abgeschlossen wurde.
- Diagramme und Grafiken erschienen in „Visualisieren“-Tabs auf Smartphones leer, und in eine Seite eingebettete Seiten zeigten „Unauthorized.“ an.
- Eine veraltete Smartphone-App blieb auf ihrem Ladebildschirm hängen.
- Bei der Rückkehr zur Smartphone-App dauerte das Laden lange oder die Verbindung wurde beim Nachholen neu aufgebaut; sie ruft jetzt nur noch den neuesten Stand ab und zeigt ihn deutlich schneller an.
- Bei einem langsamen Datenträger fror die Desktop-App kurz ein.
- „Wartet auf Agenten“ zählte Folgeanfragen als zusätzliche Agenten oder blieb nach einem Neustart stehen. Außerdem wurden umbrochene Agenten-Statusbeschriftungen und eine flackernde Bildlaufleiste in der Modellauswahl behoben.
- Antigravity füllte den Datenträger bei jedem Auslesen der Modellliste mit einer neuen Sitzungsdatei; übrig gebliebene Dateien werden im Hintergrund bereinigt (#682).
- Reguläre Modelle wie GPT-6-Luna und GPT-6.1-Terra fehlten in der Modellliste der OpenAI API, sobald ihre Healthcare-Versionen veröffentlicht wurden (#683).
- Wenn der Datenträger voll war, beendete sich der Hintergrundprozess und unterbrach alle laufenden Aufgaben. Geht beim Speichern der Speicherplatz aus, behalten im Editor geöffnete Dateien und wiederhergestellte Visualisierungen ihren bisherigen Inhalt, statt beschädigt zu werden.
- Das Fenster „Wiederherstellung erforderlich“ erschien trotz laufender App, wenn eine Seite in „Visualisieren“ langsam war.
- Die Schaltflächen „Abbrechen“ und „Jetzt senden“ unter wartenden Nachrichten waren falsch ausgerichtet. Außerdem ruckelte die Seitenleiste auf Smartphones beim Schließen.
- Eine Lücke wurde geschlossen, über die gespeicherte Passwörter von außerhalb der App ausgelesen werden konnten.
- Google verweigerte die Anmeldung im integrierten Browser.
- Beim Import aus Chrome wurden einzelne Anmeldungen ausgelassen. Klicken Sie nach dem Update einmal auf „Importieren“.
- Gespeicherte Anmeldungen wurden für Adressen, die mit `www.` beginnen, nicht gefunden.
- Symbole für Websites wie Google, Naver und Notion fehlten.
- Vorschaubilder von Webseiten und Visualisierungen blieben leer.
- Unter Android wurde das erste Tippen unmittelbar nach dem Öffnen einer Seitenleiste ignoriert.
- Nach dem Abbrechen eines Agenten blieb „Abbruch unbestätigt“ stehen (#684).
- Außerhalb des Fensters gedrückte Seitentasten der Maus wechselten den Chat.
- Nicht sichtbare Visualisierungsseiten verbrauchten Arbeitsspeicher und PC-Ressourcen; sie werden jetzt nach etwa 10 Sekunden entladen und beim Wiederöffnen an derselben Stelle samt eingegebenem Text wiederhergestellt.
- Beim Start eines neuen Chats kannte ein Agent geänderte Dateien im Repository unter Umständen nicht.
- In der iPhone-App öffnete das Tippen auf eine Benachrichtigung nicht den zugehörigen Chat, und die Schaltflächen „Zulassen“ und „Ablehnen“ blieben ohne Wirkung.
- Bei langen Aufgaben, die nur lesen und suchen, ohne Dateien zu bearbeiten, schaltete sich die automatische Komprimierung selbst ab.
- Im Bereich „Nutzung“ wurden der geschätzte Geldwert für 1 % eines Tarifs und die daraus umgerechnete Gesamtsumme nach einem einzelnen kleinen Nutzungsschritt viel zu niedrig angesetzt; beide Werte beruhen jetzt auf der Nutzung des gesamten Zeitraums.
- `mixdog exec` endete mit der früheren Antwort, statt auf den Abschluss eines Hintergrundbefehls zu warten; die anschließende Antwort wird jetzt als endgültiges Ergebnis ausgegeben.
- Windows-Pfade in Antworten (wie `C:\Users\me\.config`) verloren Backslashes oder ließen sich per Klick nicht öffnen, auch bei Ordnern mit Leerzeichen.
- Freigabe-Adressen (wie `\\server\share`) in Antworten werden aus Sicherheitsgründen nicht mehr automatisch kontaktiert, sondern erst beim Anklicken geöffnet.
- Bei einem hellen Skin auf dunklem Design waren Links, Code, Status und geänderte Zeilenzahlen schwer lesbar. Auch die „Neu“- und Versions-Labels auf Vorschauen sind jetzt gut lesbar.
- Warn- und Fehlermeldungen hatten über Skin-Bildern keinen Hintergrund. Im hellen Design erscheint das Skin-Bild jetzt auch unter Windows 10, älterem Windows 11, macOS und Linux.
- Bei der Spracheingabe in der Android-App wird das Ende einer Aufnahme nicht mehr abgeschnitten. Die Aufnahme startet jetzt in dem Moment, in dem Ihr Finger die Schaltfläche berührt, sodass das erste Wort seltener abgeschnitten wird; Musik pausiert während der Aufnahme, und bei einem Anruf oder beim Verlassen der App wird das bisher Gesagte weiterhin transkribiert.
- In einem schmalen Fenster oder auf dem Smartphone wurden lange laufende Befehle über dem Eingabefeld auf zwei Zeilen umgebrochen, sodass benachbarte Einträge ineinanderliefen; jeder Befehl nimmt jetzt eine Zeile ein.
- Beim Komprimieren einer Unterhaltung – besonders bei Agenten, die viele Dateien gelesen hatten – konnten ältere Inhalte ohne Zusammenfassung verloren gehen.
- Unmittelbar nach dem Senden einer Nachricht oder wenn während einer Antwort der Bericht eines Sub-Agenten eintraf, sprang die Unterhaltung nach oben und fiel wieder zurück.
- Ein im Hintergrund geöffneter Studio-Tab ließ Tippen und Klicken träge werden, und die Erstellung von Vorschaubildern behielt Originalbilder im Arbeitsspeicher.
- Nach einem Zurücksetzen der Grafik blieb das Terminal leer; es behält jetzt seinen Text und läuft weiter.
- `Ctrl+W` und `Ctrl+Q` schlossen die geöffnete Unterhaltung, wenn die Sitzungs-Tabs auf „Einzelner Tab“ eingestellt waren.
- Antworten auf Fragekarten weit oben in einer langen Unterhaltung erschienen verzögert statt sofort.
- Übergabezeilen zwischen Agenten erschienen in der falschen Zeile, nachdem während der Arbeit eines Agenten eine Nachricht gesendet worden war.
- Dreamina-Aufträge schlugen fehl, wenn der Download eines fertigen Bildes abbrach; sie laden es jetzt ohne erneute Berechnung nach, zeigen den Ablehnungsgrund an und lassen sich gesammelt abbrechen.
- Wenn eine Antwort endete oder gestoppt wurde oder ein Bot mit einer weiteren Nachricht fortfuhr, sackte die Unterhaltung ruckartig ab.
- Tool-Zeilen verschwanden und tauchten wieder auf, wodurch die Unterhaltung sprang.
- Bei jedem Ausführen eines Tools wackelte die Zähleranzeige in den Tool-Zeilen auf und ab.
- Während eine Antwort eintraf, wurden Links, Tabellen und Code kurzzeitig wieder als einfacher Text dargestellt.
- Beim Öffnen einer Unterhaltung mit einer langen Antwort hielt die App kurz inne.
- Nach dem Import von Anmeldungen aus Chrome blieb eine geöffnete Anmeldeseite unverändert stehen; sie lädt jetzt wieder die ursprünglich aufgerufene Seite.
- Terminals und Befehle starteten unter Windows nicht, solange PowerShell 7 aus dem Microsoft Store bereits lief (#689).
- Wurde eine wartende Nachricht während einer laufenden Aufgabe mit „Jetzt senden“ abgeschickt, pausierte das Ziel (#691).
- Sitzungen, die auf einen Agenten warteten, blieben nach dessen Abschluss stehen, statt weiterzuarbeiten (#688).

## v1.5.8 - 2026-12-20

Mit dem verbesserten Agenten-Harness von Mixdog lassen sich alle Harness-Prompts in den Einstellungen anpassen, und die stärkere Wiederverwendung gespeicherter Texte erhöht die Trefferquote im Prompt-Cache.

### Neue Funktionen

- **System-Prompt** — Unter Einstellungen › Harness-Konfiguration können Sie jetzt Systemregeln bearbeiten und umsortieren, eigene Regeln hinzufügen oder löschen, die Antwortsprache festlegen und den vollständigen Prompt in der Vorschau ansehen.
- **Rollenanweisungen** — Neue Editoren für die gemeinsamen Regeln von Lead und Bots sowie für Sub-Agenten. Auch die Prompts für Ausgabestil und Delegationsmodus lassen sich bearbeiten.
- **Modellanweisungen** — Regeln nach Anbieter, Modell, Rolle und Antwortsprache hinzugefügt. Eine Vorschau zeigt, für welche Modelle sie gelten.
- **Tool-Nutzung** — Unter Harness-Konfiguration gibt es jetzt Schalter für einzelne Tools. Legen Sie je Sitzungstyp fest, welche Tools in neuen Chats sofort oder bei Bedarf laden.
- **Hintergrundkomprimierung** — Neuer Schalter unter Einstellungen › Kontext › Komprimierung. Er ist standardmäßig aktiv und lässt eine Zusammenfassung erstellen, bevor die Unterhaltung ihr Limit erreicht.
- **Angezeigte Limits** — Im Bereich „Nutzung“ der Seitenleiste können Sie über ein neues Menü einzelne Limits je Anbieter ausblenden (#644).

### Änderungen

- Sub-Agenten mit derselben Rolle in einer Unterhaltung können in Codex jetzt denselben zwischengespeicherten Anfang des Prompts wiederverwenden.
- Die automatische Modellwahl bleibt beim verfügbaren Ersatzmodell, solange dessen Prompt-Cache nutzbar ist, auch wenn das Kontingent des Hauptmodells wieder verfügbar ist.
- Die Komprimierung nutzt zwischengespeicherte Prompts für Hintergrundzusammenfassungen, behält die letzten Anfragen und Prüfergebnisse bei und verzichtet auf den zusätzlichen Hinweis im Chat.
- In „Workflows“ lassen sich neben den Modellen integrierter Agenten auch deren Anweisungen und Persönlichkeit bearbeiten. Anweisungsdateien aus Projekt- oder Benutzerordner verwalten Sie unter Einstellungen › Arbeitsweise.
- Die Einrichtung bietet bei Bedarf die Installation von Git an. Bis Mixdog die Zugangsdaten des jeweiligen Anbieters gelesen hat, erscheint „Wird geprüft…“ statt „Verbunden“.
- Die Diktierfunktion nutzt Ihre Sprache und die Spracherkennung von Silero, um kurze Antworten von Hintergrundgeräuschen zu unterscheiden. Unter Android werden WAV-Aufnahmen jetzt korrekt importiert.
- Vorschläge für die nächste Nachricht verschwinden beim Tippen und erscheinen wieder, wenn Sie das Eingabefeld leeren. Auf dem Smartphone zum Übernehmen nach rechts darüberwischen.
- Vorschläge erscheinen einzeilig ohne `Tab`-Hinweis. Zu Gesprächsbeginn und nach fehlgeschlagenen oder abgebrochenen Antworten entfallen sie. Mixdog filtert Fragen, Lob und zu lange Vorschläge heraus.
- „Antworten auf Fragen bestätigen“ und „Nächste Nachricht vorschlagen“ finden Sie jetzt unter Einstellungen › Allgemein statt unter Einstellungen › Anzeige.
- Bei laufenden Tools oder anderen Statusmeldungen verschwindet „Denkt nach“. Zeit und Tokenzahl erscheinen nach zwei Sekunden; Wartezeiten auf Antworten oder Freigaben zählen nicht zur Arbeitszeit.
- Die Live-Tokenschätzung erfasst eingehenden Text, Tool-Argumente und Denkschritte, wiederholte Antworten nur einmal. Sie sinkt während einer Antwort nicht und wird nach der Komprimierung zurückgesetzt.
- Mixdog entlädt die meisten nicht angezeigten Chats nach etwa einer statt zehn Minuten. Das spart Arbeitsspeicher bei vielen offenen Chats.
- Mixdog schreibt seltener auf den Datenträger: Unveränderte Chatlisten und Cookies werden übersprungen, Suchindexänderungen gebündelt und wiederholte Kopien bei der Änderungsverfolgung vermieden.
- „Nutzung“ zeigt auf Desktop und Smartphone einfachere Tabellen, auf dem Smartphone eine 2×2-Übersicht und in der Seitenleiste runde Anbietersymbole.
- Chats auf dem Smartphone scrollen ohne Hintergrundunschärfe flüssiger. Nachrichtenschaltflächen sind kleiner, und beim Wischen gleiten Bereiche ab der Stelle hinaus, an der Sie loslassen (#645).

### Fehlerbehebungen

- Doctor meldete eine gestoppte Speicherdatenbank als intakt oder ungeprüftes Git als fehlend. Das Terminal weist jetzt auf bereits laufende Prüfungen hin.
- Doctor öffnete bei der Reparatur lokaler Modelle die falsche Einstellungsseite. Jetzt gelangen Sie direkt zum integrierten lokalen Modell.
- Behoben, dass die Speicherdatenbank unter Arch Linux oder auf Systemen mit russischen Gebietseinstellungen nicht startete (#642, #643).
- Nach einem Commit blieb über dem Nachrichtenfeld eine Lücke oder die Git-Schaltfläche verschwand.
- Tool-Aufrufe und spätere Nachrichten erschienen vor dem vorangehenden Antworttext.
- Nach Abschluss eines Hintergrundschritts stand statt seines Namens „Tool“. Verborgene Werkzeuge wie Rückfragen zeigen auch in bestehenden Chats keine Abschlussmeldung mehr.
- Bei vorzeitigem Abbruch der Generierung endeten Unterhaltungstitel mitten in einem Zeichen. Mixdog versucht es jetzt mit dem nächsten konfigurierten Modell.
- Nach erneuter Verbindung oder Rückkehr aus dem Hintergrund spielten Smartphones Antworten erneut ab oder verloren die Leseposition. Die Unterhaltung aktualisiert sich jetzt in einem Schritt.
- „Suchen“ ließ Treffer in langen Antworten außerhalb des sichtbaren Bereichs. Jetzt wird die Fundstelle zentriert (#648).
- Die Bildschirmaufnahme auf dem Computer lief nach dem Ende der Fernfreigabe weiter (#660).
- Beim erneuten Verbinden des Computers blieb der Nachrichtenversand über das Relay auf dem Smartphone hängen (#659).
- Antigravity ACP lehnte nach einem Abbruch oder einer erneuten Verbindung gültige Tool-Aufrufe ab (#615, #619, thanks @oneulddu).
- Antigravity beendete sich, während noch ein Tool im Hintergrund lief (#616).
- Antigravity CLI speicherte Anmeldetokens im macOS-Anmeldeschlüsselbund statt in separaten Dateien (#617).
- Ein Hinweis beim Fortsetzen ließ das Modell fälschlich annehmen, mit Antigravity seien auch Mixdog-Agenten und Hintergrundaufgaben neu gestartet worden (#620).
- Mit „Rückgängig“ ließ sich nicht gezielt die ausgewählte Nachricht aus der Warteschlange eines beschäftigten Agenten entfernen (#579, thanks @22nsuk).
- Sub-Agenten luden beim Fortsetzen alle Tools auf einmal statt weiterhin bei Bedarf (#581, thanks @jiisq).
- „Erneut versuchen“ zeigte nach einer unvollständigen Antwort die automatische Anweisung zum Fortsetzen als Ihre eigene Nachricht an.
- Beim Lesen älterer Nachrichten übernahmen neue Fragen und Freigabeanfragen den Tastaturfokus oder ließen den Chat nach unten springen.
- Bot-Sitzungen ignorierten die Kontexteinstellungen des Modells oder Änderungen an `AGENT.md` und anderen Anweisungen (#638, #587).
- Die Webhook-Liste blieb bis zum Öffnen von „Projekte“ leer. Zeit- oder Webhook-gesteuerte Aufgaben meldeten ihre Ergebnisse nicht an den Bot zurück (#614, #629).
- Zeitüberschreitungen bei der Komprimierung wurden als Überschreitung des Kontextlimits angezeigt (#583).
- Beim Warten auf die Hintergrundzusammenfassung stand im Status ein zufälliger Text statt „Unterhaltung wird komprimiert“.
- Die Anzeige der Kontextauslastung sprang nach der Komprimierung hin und her.
- War die zwischengespeicherte Anfrage zur Zusammenfassung nicht verfügbar, brach die Antwort mit einem Komprimierungsfehler ab, statt die Komprimierung erneut zu versuchen (#661, thanks @Lahai-Roi).
- Unter Windows konnten Befehle trotz Zeitüberschreitung beim Start später noch ausgeführt werden und Dateien ändern (#663, thanks @Lahai-Roi).
- Unter Windows scheiterte das Zusammenführen von Änderungen isolierter Agenten, wenn das Projekt symbolische Links auf Dateien versionierte (#665, thanks @Lahai-Roi).
- In der mobilen App konnten laufende Anfragen fehlschlagen, wenn Sie beim Verbindungsabbruch die App wechselten (#667).
- Auf Tablets und aufgeklappten Faltgeräten sendete die Eingabetaste die Nachricht statt eines Zeilenumbruchs. „Zurück“ schloss die App statt der aktuellen Ansicht (#668).

## v1.5.7 - 2026-12-17

Diese Version fügt die manuelle und automatische Bereinigung von Sicherungspunkten hinzu, macht lange Antigravity ACP-Unterhaltungen zuverlässiger und entfernt den zusätzlichen Abstand über dem mobilen Eingabefeld.

### Neue Funktionen

- **Projekt-Sicherungspunkte** — Speicherbelegung und „Alle Sicherungspunkte löschen“ unter Projekteinstellungen › Sicherungspunkte hinzugefügt. Das Löschen von Sicherungspunkten lässt Dateien, Unterhaltungen und den Git-Verlauf unangetastet (#589).
- **Automatische Bereinigung** — „Sicherungspunkte bereinigen, wenn Sitzungen automatisch gelöscht werden“ unter Einstellungen › Allgemein › Sitzungen hinzugefügt. Die Option ist standardmäßig aktiv und behält Sicherungspunkte, die von anderen Sitzungen genutzt werden.

### Änderungen

- Neue Profile so geändert, dass Sitzungen nach 7 Tagen Inaktivität archiviert und 30 Tage nach der Archivierung gelöscht werden. Bestehende Einstellungen bleiben unverändert.
- `session` `send` in Bot-Chats so geändert, dass `notify: false` akzeptiert wird. Damit lässt sich die automatische Abschlussbenachrichtigung überspringen, wenn die andere Sitzung direkt antwortet (#590).
- Die Modellauswahl von Agenten geändert. Wird nur der Reasoning-Aufwand festgelegt, bleiben das Modell und die Fallbacks der Rolle erhalten. Wird ein Modell genannt, wird ausschließlich dieses Modell verwendet.
- Die Windows-Speicher-Laufzeitumgebung so geändert, dass sie eine signierte `vector.dll` enthält (#602).

### Fehlerbehebungen

- Behoben, dass Antigravity ACP einen Durchgang als abgeschlossen markierte, wenn das Modell Werkzeugaufrufe und -ergebnisse ausgab, ohne die Werkzeuge tatsächlich auszuführen (#598).
- Behoben, dass Antigravity ACP nach einer Komprimierung zu große Anfragen erneut sendete oder nach einem Modellwechsel das falsche Anfragelimit verwendete (#599).
- Behoben, dass Antigravity ACP eine erfolgreiche Änderung des Reasoning-Aufwands meldete, obwohl die angeforderte Stufe nicht wirksam geworden war.
- Behoben, dass die Bereinigung von Sicherungspunkten laufende Arbeiten störte oder Daten entfernte, die nach einem Neustart noch für „Rückgängig“ benötigt wurden.
- Behoben, dass Agenten ein in Konflikt stehendes Arbeitsverzeichnis in einem verwalteten Worktree stillschweigend ignorierten. Mixdog meldet den Konflikt nun, bevor der Agent startet (#569).
- Behoben, dass ein fortgesetzter Agent auf einem Fallback-Modell kurzzeitig zum ursprünglichen Modell zurückwechselte, obwohl dessen Kontingent noch erschöpft war.
- Behoben, dass die Statusleiste auf Mobilgeräten zu weit über dem Eingabefeld saß und die Unterhaltung beim Schließen verschob (#603, #610, thanks @Lahai-Roi).
- Behoben, dass Einträge in der rechten Seitenleiste sprangen, wenn sich „Kontext“ während einer Antwort aktualisierte.
- Behoben, dass frisch aktualisierte Anthropic-OAuth-Tokens manchmal verloren gingen, wenn zwei Prozesse gleichzeitig Zugangsdaten speicherten (#604).
- Behoben, dass die Cursor-Überwachung unter Windows stoppte, wenn der Eingabe-Helfer mit erhöhten Rechten beendet wurde.
- Behoben, dass ein Relay-Update verhinderte, dass sich Nutzer aus der Ferne mit der Web-App verbinden konnten (#597).

## v1.5.6 - 2026-12-16

Diese Version fügt die Mehrkonto-Unterstützung für Antigravity ACP hinzu, führt den GPT-6.3 Persistent-Modus ein und erleichtert die Navigation in langen Unterhaltungen.

### Neue Funktionen

- **Antigravity ACP-Konten** — Mehrere Google-Konten, eine kontobezogene Nutzungsanzeige sowie zwei automatische Wechselmodi hinzugefügt: „Beim Limit wechseln“ und „Meiste Reserve zuerst“ (#512).
- **Kontoauswahl** — Kontoauswahl pro Modell und Nutzungsobergrenzen pro Konto hinzugefügt. Erreicht ein angeheftetes oder manuell gewähltes Konto seine Obergrenze, stoppt die Arbeit dort, statt das Konto zu wechseln.
- **GPT-6.3 Persistent-Modus** — Die Reasoning-Stufe ∞ und `/persistent` für die OpenAI API und berechtigte ChatGPT-Abonnementmodelle hinzugefügt (#563).
- **Automatischer Fallback** — Automatische Übergabe an ein Fallback-Modell hinzugefügt, wenn ein ACP-Agent mitten in einer Aufgabe sein Kontingent erreicht. Bis zum Zurücksetzen nutzen auch neue Sitzungen das Fallback-Modell (#510).
- **Modellverwaltung** — Favoriten und Sichtbarkeitsoptionen für ACP-Modelle sowie vier Reasoning-Stufen für DeepSeek hinzugefügt (#545, #532, thanks @Lahai-Roi).
- **Modellwahl für Agenten** — Möglichkeit hinzugefügt, im Chat ein Modell zu nennen, das der Agent weiterverwendet, bis Sie ein anderes anfordern.
- **Unterhaltungssuche und Zeitstempel** — `Ctrl+F` (`Cmd+F` unter macOS) zum Durchsuchen geladener Nachrichten sowie Zeitstempel und „Kopieren“-Schaltflächen auf dem Desktop und auf Smartphones hinzugefügt (#532, #546, #560, thanks @Lahai-Roi).
- **Senden-Menü** — „Jetzt einfügen“ und „Nach dieser Aufgabe ausführen“ hinzugefügt, wenn Sie während einer Antwort auf Senden gedrückt halten oder rechtsklicken.
- **Farbdesigns** — 15 Designs für den hellen und dunklen Modus sowie die Design-Einstellung `reply-bold` für die Farbe von fettem Text in Antworten hinzugefügt (#561).
- **Sitzungslinks** — Kopieren › Sitzungslink hinzugefügt, damit Sie Unterhaltungen aus anderen Apps über `mixdog://session/<id>` öffnen können, auch im Linux-AppImage (#519).
- **Visual-Karten von Sub-Agenten** — Karten in der Hauptunterhaltung hinzugefügt, um von Sub-Agenten erstellte Visuals erneut zu öffnen.
- **Diktat** — Wörterliste für Namen und Fachbegriffe, eine Wellenform auf der Senden-Schaltfläche sowie eine separate Schaltfläche „Aufnahme verwerfen“ hinzugefügt (#551).
- **Einstellungen per Chat** — Chat-Steuerung für Benachrichtigungen, Diktat-Wörterliste, Startansicht, Sitzungs-Tabs, Vorschläge für die nächste Nachricht, Terminal-Scrollback und automatische Bereinigung hinzugefügt.
- **Aufgabenverwaltung** — Benutzerdefinierte Cron-Zeitpläne, automatisches Bereinigen beendeter Befehle und Agenten sowie eine Option hinzugefügt, Skills nur auf ausdrückliche Anforderung auszuführen (#530, #547, #335, #534).
- **Mediengenerierung** — Hochskalierungs-Steuerungen für Dreamina CLI 1.5.2 und die Generierung von Bildern mit transparentem Hintergrund über die Nano Banana 3 API hinzugefügt.

### Änderungen

- Agenten so geändert, dass sie für breite Untersuchungen Explore nutzen und nur noch fehlenden Kontext nachlesen. Große Suchergebnisse zeigen nun ein Beispiel pro Datei samt den passenden Zeilennummern.
- Agenten-Anweisungen gestrafft, zeilenbasierte Bearbeitung für unterstützte Modelle aktiviert und das 1-stündige Claude-Prompt-Caching auf Sub-Agenten ausgeweitet.
- Agenten so geändert, dass Git und `gh` über die Shell ausgeführt und Worktrees über `worktree` verwaltet werden. Melden Sie sich für GitHub auf Ihrem PC mit `gh auth login` an.
- Die Werkzeug-Zuordnung in Hooks geändert: Ersetzen Sie `git` und `github` durch `shell` oder `worktree`. Das Deaktivieren von Git in den Einstellungen blockiert keine Git- oder `gh`-Befehle in der Shell.
- Programmstart und Sitzungswechsel so angepasst, dass Unterhaltungen schneller öffnen und lange Chats sowie inaktive Ansichten weniger Speicher verbrauchen.
- Die Standardschriftgröße für Antworten und das Eingabefeld auf 15px angepasst. Gestreamte Antworten und Werkzeugkarten behalten beim Wachsen Ihre Leseposition bei und zeigen laufende Werkzeugzahlen an.
- Das Seitenpanel so geändert, dass die Dateiliste von einzelnen Diffs getrennt ist und vor dem Öffnen von Dateien in externen Apps nachgefragt wird.
- Die Anzeige der Ausgabegeschwindigkeit angepasst und den Verbrauch für Zusammenfassungen vom Chat-Verbrauch getrennt. `/doctor` prüft nun das aktuelle Modell und Konto und markiert Prüfungen, die nicht ausgeführt werden konnten.
- Die Erstellung von Sitzungstiteln und geplante Maintainer-Prüfungen so geändert, dass sie auf Ihr konfiguriertes Fallback-Modell wechseln, wenn das primäre Modell sein Kontingent erreicht.
- Die Medienauswahl „Auto“ so geändert, dass sie pro Medientyp den zuletzt verwendeten Generator wiederverwendet, sofern kein Modell angeheftet ist. Schlägt die Hintergrundentfernung fehl, erhalten Sie dennoch das erzeugte Bild samt Begründung.
- Smartphone-Übertragungen so angepasst, dass Dateien schneller gesendet und unterbrochene Downloads sowie die Medienwiedergabe nach einer Neuverbindung fortgesetzt werden.

### Fehlerbehebungen

- Behoben, dass „Rückgängig“ Dateien nach einer reinen Groß-/Kleinschreibungs-Umbenennung in nicht zwischen Groß- und Kleinschreibung unterscheidenden Ordnern löschte. „Rückgängig“ lässt die Datei nun unangetastet und nennt den Grund.
- Behoben, dass manuell geplante Fortsetzungen nicht liefen, wenn die automatische Fortsetzung ausgeschaltet war. Zudem behoben, dass Smartphone-Steuerungen das Planen, Abbrechen oder Fortsetzen auf einem anderen Modell im falschen Chat ausführten.
- Behoben, dass Speicher und Suche nach einem unerwarteten Beenden ihrer Datenbank nicht mehr verfügbar waren.
- Behoben, dass der Code-Analyse nach dem Wiederverbinden ungespeicherte Änderungen im aktiven Editor fehlten.
- Behoben, dass die App einfror, Sitzungswechsel blockiert waren und Tabs die vorherige Unterhaltung anzeigten, während mehrere Agenten liefen (#564).
- Behoben, dass beim schnellen Scrollen durch lange Chats Lücken entstanden und die Scrollposition verloren ging. Zudem behoben, dass das Eingabefeld in einer Schleife seine Größe änderte, bis die App abstürzte (#536).
- Behoben, dass eingereihte Nachrichten hinter dem Eingabefeld verschwanden und vorhandene Werkzeugzahlen beim Eintreffen neuer Aufrufe verschwanden.
- Behoben, dass Agenten weiterarbeiteten, Fragen abbrachen oder doppelt antworteten, während sie auf Ihre Antwort oder Freigabe warteten (#535).
- Behoben, dass Antworten als fertig erschienen, während Hintergrund-Agenten noch liefen. Zudem behoben, dass Bots während einer Übergabe Ihre direkten Anweisungen ablehnten (#553).
- Behoben, dass Sub-Agenten doppelte Berichte sendeten und Bilder verpassten, die an während einer Antwort gesendete Nachrichten angehängt waren.
- Behoben, dass Wiederholungsversuche von Claude Agenten nach einer Komprimierung einfroren. Zudem behoben, dass die Komprimierung fehlschlug, statt das Modell zu wechseln, wenn das Zusammenfassungsmodell sein Kontingent erreichte (#550).
- Behoben, dass benutzerdefinierte Kontextlimits nach einem Modellwechsel verloren gingen. Zudem behoben, dass das Kontingent eines Modells unabhängige Modelle desselben Kontos blockierte (#562, #548).
- Behoben, dass Antigravity gespeicherte Reasoning-Stufen verlor, nach einem Kontowechsel veraltete Modelle anzeigte und sich unter Windows nicht installieren ließ (#566).
- Behoben, dass Antigravity während Werkzeugaufrufen die angezeigte Kontextnutzung löschte und beim Zusammenfassen langer Unterhaltungen die jüngsten Nachrichten ausließ.
- Behoben, dass `gpt-6.3-astra` mit einem ChatGPT-Abonnement keine Bilder akzeptierte (#559).
- Behoben, dass Windows-Skripte in Pfaden mit Leerzeichen fehlschlugen, die Worktree-Einrichtung `npm` nicht starten konnte und Terminals in der falschen Größe öffneten (#565).
- Behoben, dass Dreamina-Aufträge endlos hinter früheren Anfragen warteten. Nach einem Neustart prüft Mixdog nun, ob Ergebnisse für bereits bezahlte Aufträge vorliegen.
- Behoben, dass Browser-Aktionen nach einem Seitenwechsel fehlschlugen oder auf einer veralteten Ansicht eines verdeckten Chrome-Fensters arbeiteten. Zudem behoben, dass Visualize-Tabs unerwartet wechselten oder nach einer Neuverbindung leer blieben (#531, #533, #554).
- Behoben, dass Smartphone-Verbindungen langsam waren und die PC-Bildschirmfreigabe endete, bevor ein Bild erschien. Zudem behoben, dass Bedienelemente sich überlappten, Studio-Listen abgeschnitten wurden und GIF- und WebP-Vorschaubilder fehlten (#557, #556, #552).

## v1.5.5 - 2026-12-09

Diese Version fügt die Goal-Überarbeitung im Chat hinzu, stabilisiert das Scrollen im Transkript und behebt Probleme mit wartenden Fragekarten und dem Entfernen gemeinsam genutzter Worktrees.

### Neue Funktionen

- **Goal im Chat überarbeiten** — `revise` zum `goal`-Werkzeug hinzugefügt, damit ein Agent das aktive Goal auf Anfrage ändern kann (#495, thanks @moooohung).

### Änderungen

- Die Darstellung des Transkripts so geändert, dass Ihre Leseposition beim Scrollen, beim Ändern der Fenstergröße oder beim Aufklappen von Werkzeugzeilen stabiler erhalten bleibt.
- ACP-Agenten so geändert, dass sie nach Erreichen des Ausgabelimits automatisch weiterantworten und eine Ablehnung einmal erneut versuchen.
- Die Komprimierung so geändert, dass ältere `read`- und `grep`-Ergebnisse nur noch dann zuerst gekürzt werden, wenn eine Unterhaltung in den Kontext keines Modells passt.
- Einstellungen › Modellverwaltung so geändert, dass beim Laden von Modelllisten statt null ein Lade- oder Fehlerstatus angezeigt wird.
- Suche, Explorer, Streaming und Workspace-Überwachung so angepasst, dass sie weniger CPU und Arbeitsspeicher verbrauchen.
- Touchscreens so geändert, dass „Kopieren“ und „Rückgängig“ unter Ihrer Nachricht als separate Symbole statt eines ⋯-Menüs angezeigt werden.
- Den Abstand unter Ihrer Nachricht so angepasst, dass die Symbole „Kopieren“ und „Rückgängig“ die darunterliegende Antwort nicht mehr berühren.
- Den Agenten so geändert, dass er eine mitten in einer Aufgabe gesendete Nachricht beantwortet, bevor er wieder auf Hintergrundarbeit wartet.
- Die Komprimierung so geändert, dass ein Index der Dateien und Suchanfragen erhalten bleibt, die der Agent kürzlich durchsucht hat, damit er nach dem Komprimieren die Orientierung behält.
- Die automatische Komprimierung so geändert, dass sie für den Rest eines Durchgangs mit einem Hinweis stoppt und den Agenten auffordert, abzuschließen und mit dem bisherigen Stand zu antworten, wenn sie sich dreimal ohne Bearbeitung und ohne Antwort dazwischen wiederholt.
- Antworten in anderen Sprachen als Englisch so geändert, dass die unter ihren Sprechern gebräuchlichen Lehnwörter beibehalten werden, statt sie durch einheimische Wörter zu ersetzen.

### Fehlerbehebungen

- Behoben, dass eine noch auf eine Antwort wartende Fragekarte beim Ende ihres Durchgangs als geschlossen eingeklappt wurde (#523).
- Behoben, dass ein in einem früheren Lauf von mehreren Sitzungen gemeinsam genutzter Worktree nicht entfernt werden konnte, nachdem ihn alle Sitzungen verlassen hatten (#526).
- Behoben, dass eine ACP-Sitzung ohne jeden Hinweis durch eine neue ersetzt und die Unterhaltung dabei zusammengefasst wurde (#527).
- Behoben, dass Anbieter mit einem gemeinsamen Limit die Nutzung nicht zusammen zählten und das 7D-Limit von Antigravity auch Argon-Modelle einschloss.
- Behoben, dass eine Coding-Sitzung mit eingeklappten Werkzeugläufen beim Öffnen ans Ende sprang und Sub-Agenten-Panels aufblitzten, bevor sie bereit waren.
- Behoben, dass der erneute Versuch eines fehlgeschlagenen Zeitplan- oder Webhook-Laufs diesen in eine reguläre getippte Nachricht umwandelte.
- Behoben, dass stdio-MCP-Server, die nicht starten konnten oder beendet wurden, ohne Ursache nur `transport closed` anzeigten.
- Behoben, dass Änderungen in Git-Submodulen und `.git/info/attributes` den Workspace nicht erreichten.
- Behoben, dass Vorschläge für die nächste Nachricht Markdown-Formatierung oder Assistentenhinweise anboten.
- Behoben, dass die Senden-Schaltfläche auf Smartphones während eines laufenden Durchgangs nicht bis zum rechten Rand des Eingabefelds reichte.
- Behoben, dass das Gelesen-Häkchen unter einer gesendeten Nachricht auf Smartphones weit von der Kopieren-Schaltfläche entfernt war.
- Behoben, dass das Hin-und-her-Limit eines Bots mit einem anderen Agenten nicht von vorn begann, wenn Sie dem Bot selbst eine Nachricht schickten (#529).
- Behoben, dass die Aufschlüsselung im Bereich „Kontext“ bei jeder Aktualisierung des Kontextwerts flackerte.
- Behoben, dass der Modus „Einzelner Tab“ bei Rückkehr über die Schaltfläche „Sitzungen“ in Studio blieb und „Zurück“ die gerade angesehene Sitzung übersprang.
- Behoben, dass eine durch ihr Zeitlimit gestoppte Suche manchmal die Datei nicht nannte, in der sie anhielt.
- Behoben, dass beim Beenden manchmal ein Agenten-CLI-Prüfprozess weiterlief.
- Behoben, dass Sitzungen beim Wechsel zwischen Kategorien in der Seitenleiste „Sitzungen“ sprangen oder zurückfederten, sodass Zeilen nun sanft gleiten, ohne die Liste beim Scrollen zu verschieben.
- Behoben, dass das Transkript sprang oder sein Layout verschob, während eine Sitzung fertig geladen wurde.
- Behoben, dass Dreamina-Modelllisten beim Laden hängen blieben oder bereits geladene Modelle leerten und Guthabenpreis-Prüfungen in Studio manchmal endlos luden, statt nach einer Zeitüberschreitung abzubrechen.
- Behoben, dass ACP-Sitzungen die Kontextnutzung über Werkzeugschritte hinweg falsch zählten und früher als beim konfigurierten Limit komprimierten.
- Behoben, dass beim Bearbeiten und Speichern eines Zeitplans mit benutzerdefiniertem Cron-Ausdruck dieser durch täglich um 09:00 Uhr ersetzt wurde (#530).
- Behoben, dass eine ACP-Sitzung nach einer Einstellungs- oder Skill-Änderung im Anschluss an eine manuelle Komprimierung ersetzt und ihre Unterhaltung zusammengefasst wurde (#527).
- Behoben, dass „Neu verbinden“ für Dreamina nicht erneut anmeldete, wenn die gespeicherte Anmeldung abgelaufen war.
- Behoben, dass sich Eingabefeld, Seiten-Dock und Sitzungsbereich verschoben, während ein Bereich zu einer anderen Sitzung wechselte.
- Behoben, dass automatische Updates der lokalen Modell-Laufzeitumgebung bei 99 % hängen blieben, statt auf die neue Laufzeitumgebung umzuschalten, wenn sie abgeschlossen wurden, während eine lokale Modellanfrage endete, wodurch manuelle Updates, Installationen und Zurücksetzungen blockiert waren.
- Behoben, dass MCP-Server, Terminals und andere Programme unter macOS manchmal beim Start hängen blieben, wenn mehrere gleichzeitig gestartet wurden.
- Behoben, dass der Speicher unter Windows nicht starten konnte, wenn das System die Ports reserviert hatte, die er zuerst versucht.

## v1.5.4 - 2026-12-07

Diese Version fügt „Rückgängig“ hinzu, um eine Unterhaltung samt ihrer Dateiänderungen auf eine frühere Nachricht zurückzusetzen, ergänzt den Anbieter StepFun und behebt einen Daemon-Absturz bei koreanischem Text sowie ein springendes Transkript.

### Neue Funktionen

- **Rückgängig** — „Rückgängig“ zum Menü gesendeter Nachrichten hinzugefügt, um die Unterhaltung zu diesem Punkt zurückzusetzen und danach geänderte Dateien wiederherzustellen (#485).
- **Erzwungene Wiederherstellung manuell bearbeiteter Dateien** — Eine Option hinzugefügt, um beim Rückgängigmachen auch manuell bearbeitete Dateien wiederherzustellen, zusammen mit „Erneut anwenden“, um diese Änderungen zurückzuholen.
- **StepFun-Anbieter** — StepFun als API-Schlüssel-Anbieter hinzugefügt, mit Anzeige der Step-Plan-Nutzung sowohl für die globale Region als auch für China (#497, danke an @moooohung).

### Änderungen

- Die Schaltfläche „Komprimieren“ so geändert, dass unabhängig von der Länge der Unterhaltung immer zusammengefasst wird und jede Komprimierung eine einzige Modellanfrage sendet.
- Hinweise, Toast-Meldungen und Fehlermeldungen so geändert, dass sie in Ihrer Sprache statt im englischen Original erscheinen, wobei der Originaltext in den Details verfügbar bleibt.
- Browser-Genehmigungen so geändert, dass sie nur noch erscheinen, wenn eine Schaltfläche eine Zahlung oder Bestellung bestätigt, wobei auf Smartphone und PC dieselbe Regel gilt.
- Werkzeugaufrufe, die ihr Ergebnis durch einen Absturz verloren haben, so geändert, dass sie als „Unterbrochen“ angezeigt werden, statt endlos weiterzulaufen (#484, danke an @22nsuk).
- Den Sitzungsbereich so geändert, dass er in schmalen Fenstern Platz macht, statt die Unterhaltung zu verdecken.
- Aus HTML erstellte Office-Dokumente so geändert, dass ihre Seitenvorschaubilder nicht mehr im Ordner des Dokuments abgelegt werden (#338).
- Die Schaltfläche zum Aufräumen aus der Sitzungsleiste entfernt, da sich die Liste nun selbst aufräumt.
- Die Schaltflächen an gesendeten Nachrichten so angepasst, dass sie in einer Zeile liegen, und die Startzeit der App verbessert.

### Fehlerbehebungen

- Behoben, dass der Daemon abstürzte und die Arbeit aller offenen Sitzungen verlor, wenn der Erkunden-Agent koreanischen Text verarbeitete (#516, #517).
- Behoben, dass das Transkript während der Erstellung einer Antwort, am Ende eines Durchgangs oder beim Aufklappen einer Werkzeugzeile am Ende der Unterhaltung sprang.
- Behoben, dass ein Projektordner nach dem Archivieren seiner Sitzungen und dem Entfernen des Projekts gesperrt blieb, sodass zum Umbenennen ein Neustart nötig war (#518).
- Behoben, dass sich die `@`- und `/`-Paletten nach der ersten Nachricht einer neuen Unterhaltung erst wieder öffneten, nachdem erneut in das Eingabefeld geklickt wurde.
- Behoben, dass „Antwort kopieren“ bei einer mehrteiligen Antwort nur den letzten Block kopierte (#501).
- Behoben, dass manche Unterhaltungen in Bot-Räumen als leerer Bildschirm angezeigt wurden.
- Behoben, dass Antworten von Antigravity-Bots in Gruppenräumen als leere Nachrichten erschienen (#503).
- Behoben, dass Mixy manchmal aus der Seitenleiste verschwand, nachdem ihre Unterhaltung komprimiert wurde (#511).
- Behoben, dass Antigravity-Agenten auf einer Festplatte langsam starteten und nach einer Komprimierung mit `it did not answer initialize within 60 s` fehlschlugen (#500).
- Behoben, dass der integrierte Gemini-Anbieter Gemini 4-Modelle auf einen Kontext von 256.000 Tokens begrenzte, statt das von der API gemeldete Kontextfenster zu verwenden (#505).
- Behoben, dass sich die Höhe des Seitenpanels nicht anpassen ließ, wenn es unten angedockt war (#514).
- Behoben, dass die Agentenliste nach einem OpenAI-Kontowechsel trotz Auswahl von Fast weiterhin Ultrafast anzeigte (#515).
- Behoben, dass `setup` für Modelle ohne Auto-Reasoning wie Grok 4.7 und Gemini 4 Carbon `effortAuto: true` zurückgab (#504).
- Behoben, dass `setup` beim Erstellen, Speichern oder Löschen eines Workflows mit `operation id is required` fehlschlug (#520).
- Behoben, dass das Erstellen einer Sitzung im `worktree`-Modus über das `session`-Werkzeug mit `InvalidParams` fehlschlug (#509).
- Behoben, dass `visualize open` eines Sub-Agenten Erfolg meldete, ohne dass ein Tab im Seitenpanel erschien (#498).
- Behoben, dass die Vorschau unter Einstellungen › Anzeige › Eingabefeld nicht dem aktuellen Layout entsprach (#507).
- Behoben, dass beim Speichern eines Modells für „Erkunden“ im ausgeschalteten Zustand nichts gespeichert wurde und ein fehlgeschlagener Test eines benutzerdefinierten Anbieters seine Fehlermeldung doppelt anzeigte.
- Behoben, dass beim Hinzufügen einer nicht erreichbaren Konnektor-Adresse der Dialog kommentarlos geschlossen wurde; die Ursache wird nun angezeigt, bevor etwas hinzugefügt wird.
- Behoben, dass die Liste „Verbundene Geräte“ nach der Genehmigung eines Geräts bis zu einer erneuten Verbindung bei 0 blieb (#490).
- Behoben, dass die Tabellen zur Abonnementnutzung auf Smartphones und in schmalen Fenstern fehlerhaft dargestellt wurden oder seitlich scrollten (#492).
- Behoben: Vorschauen ließen sich in der Smartphone-App nicht erneut aus einer Unterhaltung öffnen, und auf dem Smartphone gewechselte oder geschlossene Tabs erreichten den PC nicht.
- Behoben, dass die Gesamtsumme in der Detailansicht „Kontext“ nicht mit der gemessenen Nutzung übereinstimmte (#488).
- Behoben, dass der Kontextwert direkt nach einer Komprimierung anstieg, obwohl die Unterhaltung kürzer geworden war.
- Behoben, dass ein eingefügtes Bild unter einem anderen Dateinamen gespeichert wurde als in seiner Beschriftung angegeben (#487).
- Behoben, dass ein kurzer API-Schlüssel oder ein kurzes Geheimnis gewöhnliche Wörter in Fehlermeldungen von Anbietern unkenntlich machte (#479).
- Behoben, dass die Einstellung für maximale Ausgabetokens eines benutzerdefinierten Anbieters nicht in der Anfrage ankam und Agenten einen Anbieter nicht unter dem von Ihnen vergebenen Namen fanden.
- Behoben, dass die App einen Core nicht starten konnte, wenn ein veralteter Ausführungseintrag zurückgeblieben war (#478).

### Sonstiges

- Die mitgelieferte llama.cpp-Laufzeitumgebung zur Unterstützung von Qwen4-35B-A3B aktualisiert (#491).
- Abhängigkeiten mit Sicherheitshinweisen aktualisiert, darunter `dompurify`, `ws`, `electron` und `vite` (#470, #471, #472, #473, #474).

## v1.5.3 - 2026-12-03

Diese Version fügt den Dreamina-Konnektor hinzu, erweitert Studio um Bild- und Videobearbeitung, ergänzt Antwortzitate mit Seitenchat und Vorschlägen für die nächste Nachricht und überarbeitet die mobile Oberfläche neben der Isolation von Antigravity, der Komprimierung und der Medienzuverlässigkeit.

### Neue Funktionen

- **Erweitertes Studio und Medienwerkzeug** — Bild- und Videobearbeitung, geteilte Studio-Ansichten und Galerie-Boards, Live-Fortschritt über Neustarts hinweg sowie passende `media`-Werkzeugaktionen hinzugefügt.
- **Dreamina-Konnektor** — Dreamina unter Erweiterungen › Konnektoren hinzugefügt, um Bilder, Videos und Audio in Studio und über das `media`-Werkzeug zu erstellen und zu bearbeiten.
- **Zitate und Seitenchat** — Ein Auswahlmenü für Antworten hinzugefügt, um Textstellen als entfernbare Blöcke zu zitieren oder Rückfragen in einem `/btw`-Seitenchat zu stellen (#346).
- **Vorschläge für die nächste Nachricht** — Einen optionalen Vorschlag im Nachrichtenfeld nach Antworten unter Einstellungen › Anzeige › Unterhaltung hinzugefügt, der per Tab oder rechter Pfeiltaste übernommen wird (#443).
- **Telegram-Webhooks** — Einen Webhook-Typ `telegram` hinzugefügt, der seinen eigenen `X-Telegram-Bot-Api-Secret-Token`-Header prüft, ohne das Geheimnis für Durchläufe offenzulegen (#464).
- **Bilder aus der Zwischenablage unter Android einfügen** — Einfügen von Bildern aus der Zwischenablage über die Android-Tastatur und das Hinzufügen-Menü des Nachrichtenfelds hinzugefügt.

### Änderungen

- Mobile Menüs, Einstellungen, Befehlsbildschirme und Studio so geändert, dass Bottom-Sheets, eine zweistufige Navigation in den Einstellungen, Vollbild-Paletten und Safe-Area-Layouts verwendet werden.
- Fortgesetzte Unterhaltungen so geändert, dass ihr erster Durchgang startet, ohne auf die Verbindung von MCP-Servern zu warten; Aufrufe an gerade verbindende Server warten und werden sauber wiederholt.
- Antigravity-Sitzungen so geändert, dass sie in isolierten Serverprozessen laufen und ein einzelner Standby-Server für neue Aufgaben vorgewärmt wird, was Startwartezeiten und übrig gebliebene Prozesse reduziert.
- Spracheingabe so geändert, dass Ordner, Dateien und kürzlich verwendete Begriffe der Sitzung als Kontext genutzt werden, während Geräusche ohne Sprache und Wiederholungsschleifen herausgefiltert werden.
- Übergroße lokale Dateien so geändert, dass sie per Pfad angehängt werden, sodass die KI sie direkt von der Festplatte lesen kann, statt mit einem Größenfehler abzubrechen (#463).
- GPT-Token-Zählungen in der Ansicht „Kontext“ so geändert, dass sie das veröffentlichte Tokenizer-Vokabular nutzen und als ein einzelner kombinierter Wert angezeigt werden.
- Die aktiven Sitzungsfelder `provider` und `model` zu `PreToolUse`-Hook-Payloads hinzugefügt (#332).
- Desktop-Layouts, Einstellungen, Dialoge, den Routen-Editor, Studio-Modellmenüs sowie die Übersetzungen für 11 Sprachen angepasst, um schmale Bildschirme aufgeräumter und Hinweise klarer darzustellen.

### Fehlerbehebungen

- Behoben, dass Passwort- und Cookie-Importe aus Chrome 157+ unter Windows mit einem einzigen allgemeinen Fehler bei der Rechteerweiterung fehlschlugen, indem das Hilfsprogramm aktualisiert und die Fehlermeldungen bei fehlgeschlagener Rechteerweiterung getrennt wurden (#468).
- Behoben, dass Browser-Genehmigungen zusätzlich als doppelte `approval requested by hook`-Werkzeugkarte erschienen und externe ACP-Genehmigungen ihren Agentennamen oder nur dauerhaft geltende Zustimmungsregeln verloren.
- Behoben, dass Antigravity-Kontingentprüfungen im Leerlauf CLI-Prozesse im Hintergrund starteten; die Nutzung fragt den laufenden offiziellen Server nun nur noch bei aktiver Sitzung ab (#461).
- Behoben, dass die ACP-Komprimierung bei Fehlern Sitzungen verwarf oder Werkzeugergebnisse verlor; Zusammenfassungen werden nun atomar gespeichert und behalten ausführlichere Werkzeugergebnisse bei.
- Behoben, dass Gemini-Bilderzeugung und Mediendownloads mit HTTP/2-Fehlern und unklaren `fetch failed`-Meldungen fehlschlugen.
- Behoben, dass Skills ohne `when_to_use`-Auslöser ihre Beschreibung wegließen, und die Obergrenze von 80 Skills in der Liste entfernt (#459).
- Behoben, dass die ChatGPT-Modellliste hinter neu veröffentlichten Modellen zurückblieb.
- Behoben, dass das Transkript beim Ziehen der Bildlaufleiste oder beim Markieren von Text sprang und beim Zurückwechseln in eine Sitzung kurz über einer leeren Lücke gezeichnet wurde.
- Behoben, dass das Scrollen in Transkripten mit Tabellen den Seitenspeicher auf dem Desktop stetig anwachsen ließ.
- Behoben, dass nicht reagierende Fenster oder vom System beendete Renderer leer blieben, indem zum Neuladen aufgefordert und eine Aktion zum Neuladen der Oberfläche im Infobereich ergänzt wurde.
- Behoben, dass Visualize-Seiten während des Wartens auf Ihre Eingabe ausgeblendet blieben und per Skript eingefügte Bilder in der Smartphone-App nicht geladen wurden.
- Behoben, dass die Einstellungen auf dem Smartphone den Tastaturfokus festhielten, statt beim Drücken von Escape sauber zurückzugehen.
- Behoben, dass der Speicher-Start unter Windows minutenlang hängen blieb, wenn das Betriebssystem Ports im Scanbereich reserviert.
- Behoben, dass `<br>`-Tags aus einer Modellantwort wortwörtlich in generierten Sitzungstiteln landeten.
- Behoben, dass sich Sitzungen unter „Wartet auf Sie“ oder „Arbeitet“ in der Seitenleiste nicht auf „Favoriten“ oder Projektordner ziehen ließen.
- Behoben, dass die Modellauswahl geöffnet wurde, während das gewählte Modell außerhalb des sichtbaren Bereichs lag, und ein Mittelklick die Liste verschob.
- Behoben, dass Vorschauen für von Agenten außerhalb des Projektordners bearbeitete Dateien nicht geöffnet werden konnten, und Hinweise auf fehlende Dateien sowie fehlgeschlagene Vorschauen neben das Panel verschoben.
- Behoben, dass die Tipp-Anzeige in Bot-Chats nicht der letzten Antwort des Durchgangs folgte.
- Behoben, dass beendende Agenten kurz den Status `unknown` anzeigten, bevor sich der Status stabilisierte.
- Behoben, dass mobile Symbolschaltflächen eine hängen gebliebene Hover-Hervorhebung behielten, die `+`-Schaltfläche im Drawer auf schmalen Smartphones abgeschnitten wurde und Zeilen in den Einstellungen nicht umbrachen.
- Behoben, dass die Befehlspalette unterhalb schmaler Desktop-Fenster abgeschnitten wurde, und die doppelte Aktualisieren-Schaltfläche über verbundenen Antigravity-ACP-Konten entfernt.
- Behoben, dass Überschreitungen des Anhangsbudgets zu viele frühere Anhänge verwarfen, statt sie sauber über Verweise zu verkleinern.
- Behoben, dass eine leere Liste unter „Meine Skills“ die Hinzufügen-Schaltfläche wiederholte, statt eine Meldung für den leeren Zustand anzuzeigen.
- Behoben, dass lange laufende Antigravity-Fragen und -Übergaben wie beantwortet aussahen; die Karte bleibt nun offen, bis Sie antworten.
- Behoben, dass reguläre Coding-Sitzungen bei jedem nicht klassifizierten Antigravity-Werkzeugaufruf um Genehmigung baten.

## v1.5.2 - 2026-12-01

Diese Version teilt die Reihenfolge der Seitenleiste „Sitzungen“ zwischen Desktop und Smartphone und behebt Probleme mit der Bildschirmansicht auf dem Smartphone, einer Konnektor-Anmeldung und einer leeren Agentenliste.

### Änderungen

- Die Reihenfolge von Abschnitten und Projektordnern in der Seitenleiste „Sitzungen“ wird nun zwischen Desktop und Smartphone geteilt, und Abschnitte lassen sich jetzt über oder unter die Projekte verschieben (#426).

### Fehlerbehebungen

- Behoben, dass die Bildschirmansicht eines Browser-Tabs auf dem Smartphone die Verbindung zum Desktop trennte, sodass die Ansicht nie erschien (#445).
- Behoben, dass die Anmeldung bei Konnektoren wie Capacities mit `invalid_scope` abgelehnt wurde (#444).
- Behoben, dass die Liste „Agenten“ unter „Workflows“ leer war, wenn die Anweisungen der Agenten lang waren (#446).
- Behoben, dass das Entfernen eines Anhangs-Chips aufeinanderfolgende Leerzeichen in der gerade getippten Nachricht zusammenzog (#447, danke an @22nsuk).
- Behoben, dass eine OpenAI-Antwort abgeschnitten wurde, wenn sie kurz vor dem 60-Minuten-Limit der Verbindung begann (#449).
- Behoben, dass `/resume` im Terminal nicht den ausgewählten Chat öffnete und das Beenden des Terminals mehr als 2,5 Sekunden dauerte (#452).
- Behoben, dass die Optionen der Nutzungsleiste, wie der Prozentwert und die Anzahl der Plätze, nach einem Neustart der Desktop-App auf ihre Standardwerte zurückgesetzt wurden (#451).
- Behoben, dass jede Websuche fehlschlug, wenn sie an Antigravity weitergeleitet wurde (#453).
- Behoben, dass Antigravity bei einem Google-Konto, das nur über Gemini-Modelle verfügt, „Keine Modelle“ anzeigte (#454).
- Behoben, dass OpenAI-API-Modelle wie GPT-6.2 Sol und GPT-6.2 Astra in der Modellliste fehlten (#457).
- Behoben, dass eine vom Smartphone gesendete Nachricht erst bei der Rückkehr in die App zugestellt wurde, wenn die App direkt nach dem Senden verlassen wurde (#427).
- Behoben, dass der für ein Projekt angezeigte Branch auf einem Mac nach zwei kurz aufeinanderfolgenden Branch-Wechseln auf dem alten stehen blieb.
- Behoben, dass die Mikrofon-Schaltfläche auf dem Desktop und dem Smartphone nach einem Update aus dem Nachrichtenfeld verschwand, wenn die Sprachtranskription zuvor installiert worden war.
- Behoben, dass die Änderungen eines Durchlaufs für eine außerhalb des Projektordners bearbeitete Datei einen Fehler statt des Diffs anzeigten.
- Behoben, dass ein Mac für Dutzende Sekunden einfror, wenn mehrere Office-Dokumente gleichzeitig konvertiert oder in der Vorschau angezeigt wurden.
- Behoben, dass die Statusanzeige laufender Werkzeuge die bisherigen Meldungen eines Werkzeugs verlor, sobald der nächste Werkzeugaufruf startete.
- Behoben, dass die iOS-App mit 1.5.1 nicht aktualisiert wurde; der TestFlight-Build entspricht nun der Android-App.

## v1.5.1 - 2026-11-30

### Änderungen

- Fehler zeigen nun eine kurze Überschrift und den nächsten Schritt an, während der Originaltext unter „Details anzeigen“ liegt; vorübergehende Zustände werden nicht mehr als Fehler angezeigt.
- Effizienz und Fehlerrate der integrierten Werkzeuge insgesamt verbessert.
- Schnellere Dateisuche und Codestruktur-Abfragen in großen Ordnern.
- Option „Prozentwert in der Leiste anzeigen“ im Menü „Nutzung“ hinzugefügt; wenn aktiviert, wird die Nutzung für den längsten Zeitraum als Prozentzahl unter dem jeweiligen Anbieter-Balken in der Leiste angezeigt (#441).
- Überschriften in Antworten kleiner und leichter gestaltet, sodass Abschnittstitel den umgebenden Text nicht mehr dominieren.

### Fehlerbehebungen

- Behoben, dass Gesprächszusammenfassungen und die Speicherbereinigung fehlschlugen, wenn Anbieter nur per Anmeldung verbunden sind; Antigravity-Sitzungen blieben bei der ersten Zusammenfassung stehen (#429, #431).
- Behoben, dass Shift+Enter während der koreanischen Eingabe das letzte Zeichen in die nächste Zeile verschob und eine zusätzliche Leerzeile einfügte (#425).
- Behoben, dass Shell-Befehle unter Windows eine Sitzung Dutzende Minuten lang blockierten, wenn PowerShell nicht startete; das Zeitlimit des Aufrufs gilt nun auch für den Start, und ein installiertes PowerShell 7 wird der Store-Version vorgezogen (#428).
- Behoben, dass der Schalter „Git & GitHub“ unter Windows Git als fehlend meldete, obwohl das Git-Panel es gefunden hatte; Schalter, Werkzeugliste und Panel suchen Git nun auf dieselbe Weise (#424).
- Behoben, dass Folgeanweisungen an einen Agenten, der Bilder angesehen hatte, mit „0 of N images in this conversation are checked“ abgelehnt wurden; bereits geprüfte Bilder werden nicht erneut gezählt, und die Anweisung eines Agenten wartet, bis die Prüfung abgeschlossen ist (#432, #434).
- Behoben, dass die Modellliste im Bot-Profil nach dem Verbinden von Antigravity keine Antigravity-Modelle anzeigte; die Liste folgt nun dem Bereitwerden oder Entfernen des Agenten (#433).
- Behoben, dass die Engine nach dem Update nicht startete, wenn der Datenordner eine Junction oder einen Symlink enthält; verknüpfte Einträge bleiben nun unverändert (#416).
- Behoben, dass Nachrichten, die während einer laufenden Aufgabe gesendet wurden, an der falschen Stelle oder gar nicht erschienen (#417).
- Behoben, dass Einrichtungsanfragen aus einer Unterhaltung die Desktop-App nicht erreichten oder lange ohne Antwort warteten (#418).
- Behoben, dass ACP-Agenten beim Start installiert und aktualisiert wurden, obwohl die Funktion ausgeschaltet war (#419).
- Behoben, dass Antigravity als verbunden angezeigt wurde, bevor die Gemini-Anmeldung abgeschlossen war; ein fehlgeschlagener Schritt zeigt nun den Grund und eine Option zum erneuten Versuch an (#423).
- Behoben, dass Linux bei jedem Lesen eines Schlüssels eine neue Schlüsselbund-Verbindung öffnete, was wiederholte Entsperrabfragen auslöste (#412; danke an @115dkk für #421).
- Behoben, dass einige Shell-Programme unter Windows nicht gestartet werden konnten (#415).
- Behoben, dass das Speicher-Embedding unter Linux nicht lief (#414).
- Behoben, dass das Laden der Modellliste von Vertex AI immer fehlschlug und Gemini-Modelle die Aufwandsstufe `xhigh` ablehnten (#413; danke an @moooohung für #422).
- Behoben, dass Bot-Sitzungen Fortschrittsanweisungen erhielten, die für Coding-Sitzungen gedacht waren (#410).
- Behoben, dass breite Tabellen, lange Überschriften und lange Dateilinks am Rand der Unterhaltung abgeschnitten wurden; breite Tabellen lassen sich nun seitwärts scrollen.
- Behoben, dass die Smartphone-App nach der Rückkehr aus dem Hintergrund eine gesendete Nachricht als Zeitüberschreitung zurückgab.
- Behoben, dass archivierte Sitzungen nach Ablauf ihrer Aufbewahrungsfrist nicht entfernt wurden, solange ein Shell-Auftrag lief.
- Behoben, dass MCP-Server beim Beenden ihre Prozesse zurückließen.
- Behoben, dass `mixdog exec` bei einer Unterbrechung mit einem anderen Exit-Code und Datensatz als 1.4.5 endete.
- Behoben, dass die iOS-App mit 1.5.0 nicht aktualisiert wurde; der TestFlight-Build entspricht nun der Android-App.
- Behoben, dass die Modellliste von OpenCode Go ohne Grund leer war; die in der OpenCode-Konsole aktivierten Modelle werden nun aufgelistet, und wenn keines verfügbar ist, zeigt die App an, was zu tun ist (#436).
- Behoben, dass der Speicher auf Windows-Konten nicht startete, deren Benutzername nicht-englische Zeichen enthält (#437).
- Behoben, dass die anderen Agenten auf demselben Server mit „The agent's session was closed.“ getrennt wurden, wenn sich ein Agent nur langsam öffnete.
- Behoben, dass Antigravity-Agenten im Verlauf einer langen Sitzung immer mehr Arbeitsspeicher verbrauchten.
- Behoben, dass Antigravity-Agenten bei langen Aufgaben die Unterhaltung immer wieder komprimierten und nie fertig wurden.
- Behoben, dass Agenten als abgeschlossen gemeldet wurden, obwohl ihre Arbeit noch lief; der Bericht nennt nun, was noch läuft.
- Behoben, dass nach der Eingabe eines Geräte-Anmeldecodes kurze Zahlen und Wörter in Unterhaltungen ausgeblendet wurden.
- Behoben, dass das Speicher-Werkzeug bei einer fehlerhaften Anfrage alle gespeicherten Erinnerungen löschen konnte.
- Behoben, dass der Speicherverbrauch der App stark anstieg, sobald der angezeigte Verlauf lang wurde.
- Behoben, dass ein Agent, der mit „Compact failed.“ gestoppt hatte, bei jedem erneuten Start unter demselben Tag wieder fehlschlug; er startet nun in einer neuen Sitzung, und der Fehler nennt die Ursache (#435).
- Behoben, dass Zeitpläne nach einer automatischen Anpassung der PC-Uhr zur vorgesehenen Zeit nicht ausgeführt, sondern stillschweigend übersprungen wurden; übersprungene Ausführungen werden nun protokolliert.
- Behoben, dass die Unterhaltung einer laufenden Antwort schon bei einer leichten Berührung des Mausrads oder Trackpads nicht mehr folgte; das Mitscrollen stoppt nun erst, wenn Sie nach oben scrollen.
- Behoben, dass sich während der Aktualisierung der Antigravity-Nutzung – etwa nachdem der PC aus dem Ruhezustand aufgewacht ist – von selbst eine Google-Anmeldeseite im Browser öffnete (#442).
- Behoben, dass die Antigravity-Anmeldung auf einigen Windows-PCs ohne Link und ohne Browserseite bei „Warten…“ stehen blieb; sie zeigt nun den aktuellen Schritt und den Grund für ein Fehlschlagen an (#440).
- Behoben, dass Computer Use bei Gemini-Modellen an die falsche Stelle klickte.
- Behoben, dass Antigravity-Sitzungen die Unterhaltung direkt im nächsten Schritt nach dem Komprimieren erneut zusammenfassten und die Token-Geschwindigkeit unmöglich hohe Werte anzeigte.
- Behoben, dass Zeilen in der Unterhaltung flackerten oder sprangen, während ein Agent arbeitet: blinkende Werkzeugkarten, nach dem Beantworten springende Fragekarten (auch von einem anderen Gerät aus) und doppelte Wartezeilen.
- Behoben, dass ein Durchlauf, der auf einen Shell-Befehl oder eine Aufgabe wartete, nicht bemerkte, wenn ein anderer Agent fertig war; das Warten endet nun wie in 1.4.5, sobald das Ergebnis eintrifft.


## v1.5.0 - 2026-11-28

Hallo an alle, die Mixdog lieben. Ich bin Plankton, der Maintainer von Mixdog.

Zunächst tut es mir wirklich leid, dass dieses Update viel später erschienen ist als geplant. Vielen herzlichen Dank, dass Sie so lange gewartet haben.

In Mixdog 1.5.0 habe ich die Engine in Rust neu geschrieben. Das war ein großer Umbau mit Blick auf die langfristige Zukunft von Mixdog. Dadurch verbraucht die Engine deutlich weniger Speicher, kommt besser mit mehreren Sitzungen und Agenten gleichzeitig zurecht und läuft schneller und stabiler.

Da es in letzter Zeit vermehrt zu Sperrungen von Antigravity-Konten gekommen ist, habe ich Antigravity ACP eingeführt, das eine Verbindung zum offiziellen ACP-Server von Google herstellt. Diese Methode läuft über den offiziellen Server und birgt bekanntermaßen ein geringeres Sperrrisiko als die bisherige. Bitte nutzen Sie Antigravity künftig, indem Sie Antigravity ACP unter Einstellungen › Anbieter › Antigravity ACP installieren und verbinden.

Direkt nach dem Wechsel können vereinzelt noch Fehler bestehen, aber ab jetzt werde ich wieder wie gewohnt sofort darauf reagieren und sie beheben. Ich werde hart daran arbeiten, Ihnen zu zeigen, wie sich Mixdog schnell weiter verbessert.

Beim ersten Start nach dem Update werden Ihre bestehenden Daten in das neue Format umgewandelt, und der Fortschritt wird angezeigt. Wenn Sie viele Daten haben, kann dies eine Weile dauern – schließen Sie die App bitte nicht, bis der Vorgang abgeschlossen ist.

Falls Sie auf Probleme stoßen, teilen Sie sie mir bitte auf [GitHub Issues](https://github.com/tribgames/mixdog/issues) oder in der App über Einstellungen › Über › Feedback geben mit. Beachten Sie, dass 1.4.5 einen Datenordner nicht mehr öffnen kann, sobald 1.5.0 einmal darauf ausgeführt wurde. Wenn Sie eventuell zu 1.4.5 zurückkehren möchten, kopieren Sie vor dem Update Ihren Datenordner (`~/.mixdog/data`, unter Windows `C:\Users\<username>\.mixdog\data`). Um zurückzukehren, installieren Sie 1.4.5 neu und ersetzen Sie den Datenordner durch diese Kopie.

Noch einmal meinen herzlichen Dank an alle, denen Mixdog am Herzen liegt und die darauf gewartet haben.

### Neue Funktionen

- **Antigravity ACP** — Karte für Antigravity ACP unter Einstellungen › Anbieter zum Installieren, An- und Abmelden hinzugefügt, mit den zugehörigen Modellen und Aufwandsstufen in der Modellauswahl.
- **Sitzungsbereich** — Abschnitte für Ziel, To-do, Agenten, Kontext, Änderungen und Ausgaben hinzugefügt, mit einer Agenten-Karte, die Agenten nach Rolle und Modell gruppiert und nach Status filtert.
- **Dateitabs im Seitenbereich** — Dateitabs im Seitenbereich hinzugefügt, die ungespeicherte Änderungen beim Wechseln zwischen Tabs behalten.
- **Netzwerk-Proxy** — Proxy-Modi „System“, benutzerdefiniertes `http`/`https`/`socks5` und „Aus“ mit Verbindungstest unter Einstellungen › System › Netzwerk-Proxy hinzugefügt (#317).
- **Neue Sitzungen aus jeder Sitzung** — Möglichkeit hinzugefügt, eine unabhängige neue Sitzung aus jeder beliebigen Sitzung heraus zu starten, nicht nur aus einem Bot-Chat (#336).
- **Vertex AI-Modellliste** — Von Vertex AI-Publishern bereitgestellte Modelle zur Liste hinzugefügt, sodass neue Gemini- und Claude-Modelle ohne App-Update erscheinen (#363).

### Änderungen

- Sitzungswechsel so geändert, dass die Unterhaltung sofort erscheint und lange Unterhaltungen nur den sichtbaren Ausschnitt laden.
- Fernverbindung des Smartphones so geändert, dass sie beim Öffnen sofort direkt eine Verbindung zum PC aufbaut, sowie TCP- und TLS-Relay-Pfade für Netzwerke hinzugefügt, die UDP blockieren.
- Fallback-Ketten so geändert, dass sie zwei Modelle desselben Anbieters akzeptieren und jede Zeile anzeigt, wie sich ihre Route anmeldet (#367, #340).
- „Zuletzt“ in der Seitenleiste so geändert, dass Einträge dort abgelegt werden können: Ein dort abgelegter Favorit wird aus den Favoriten entfernt, und eine Projektsitzung verlässt ihr Projekt (#395).
- Browser-Aktionen so geändert, dass zuerst bestehende Sitzungen und gespeicherte Logins genutzt werden; nur Passwörter, Karten, Codes oder Identitätsprüfungen werden übergeben.
- Android-App so geändert, dass sie einen Wiederverbindungsbildschirm zeigt, sich bei Rückkehr des Netzwerks oder beim erneuten Öffnen der App automatisch wieder verbindet und „Anderen PC wählen“ anbietet.
- Entfernen von Worktrees so geändert, dass ein Branch nur gelöscht wird, wenn Mixdog ihn erstellt hat und Git ihn als zusammengeführt betrachtet.

### Fehlerbehebungen

- Behoben, dass die App bei vielen geöffneten Sitzungen langsamer wurde oder stockte (#316).
- Behoben, dass das Smartphone aus externen Netzwerken keine direkte Verbindung zum PC herstellen konnte und immer über den Relay-Server ging.
- Behoben, dass Klicks von Computer Use auf HiDPI-Displays Ziele verfehlten und eigene Eingaben jeden Agenten statt nur des unterbrochenen pausierten (#323).
- Behoben, dass arbeitende Worker und Unteragenten als hängend angezeigt wurden (#319).
- Behoben, dass Ablaufdaten von Reset-Tickets im Nutzungs-Popup abgeschnitten wurden (#324).
- Behoben, dass sich der Text in der Live-Statuszeile in schmalen Fenstern überlagerte (#326).
- Behoben, dass der Fensterrahmen unter Windows beim Fokuswechsel flackerte.
- Behoben, dass ein voller Datenträger den Hintergrunddienst beendete.
- Behoben, dass `/stop` bereits abgeschlossene Shell-Aufträge als „Konnte nicht gestoppt werden“ meldete.
- Behoben, dass die Smartphone-App Seitenleisten verspätet öffnete, nach einer einzelnen verpassten Bestätigung die Verbindung trennte und beim Starten der Spracheingabe hängen blieb.
- Behoben, dass der Tab einer archivierten Sitzung nicht geschlossen wurde (#352).
- Behoben, dass die Schaltflächen im Skin-Dialog aus dem sichtbaren Bereich geschoben wurden (#384).
- Behoben, dass die Archivieren-Schaltfläche in jeder Sitzungszeile an einer anderen Stelle saß (#357).
- Behoben, dass im integrierten Browser ausgewählte HID-Geräte sich nicht verbanden und keine Gerätenamen anzeigten (#313, #314).
- Behoben, dass die Liste „Sitzungen“ beim Zurückkehren aus einem anderen Menü leere Zeilen zeigte oder nach oben sprang (#315).
- Behoben, dass mathematische Formeln während des Streamings kurz einen Fehler anzeigten.
- Behoben, dass die App leer blieb, wenn die Engine nicht starten konnte; nun erscheint eine Karte für den Startfehler.

## v1.4.5 - 2026-11-03

Diese Version beschleunigt laufende Claude-Unterhaltungen, ordnet den Bereich „Sitzungen“ nach Projekt und Branch, führt Studio-Pinnwände ein und verbessert die Stabilität bei paralleler Arbeit.

### Neue Funktionen

- **Studio-Pinnwände** — Studio-Ergebnisse über das Menü des Eingabefelds auf Pinnwänden organisieren und frühere Arbeiten über die linke Seitenleiste durchsuchen.
- **Projekte in Sitzungen** — Gruppiert Sitzungen im Bereich „Sitzungen“ nach Projekt, mit Unterkategorien für jeden Branch bei Projekten mit mehreren Branches.
- **Startbildschirm-Einstellung** — In den Einstellungen festlegen, womit ein neues Desktop-Fenster geöffnet wird; standardmäßig wird eine neue Sitzung ohne Projekt gestartet, ohne leere Tabs anzuhäufen (#312).
- **Schnellere Claude-Antworten** — Laufende Claude-Unterhaltungen senden nach der ersten Anfrage nur noch neue Nachrichten, was Antworten beschleunigt und bei Bedarf auf eine vollständige Anfrage zurückgreift.
- **HID-Geräte im integrierten Browser** — Websites im integrierten Browser können sich nun mit ausgewählter HID-Hardware verbinden (#250).
- **Seitenaktionen in Visualize** — Agenten können nun direkt in geöffneten HTML-Seiten in Visualize klicken, tippen und scrollen, um Oberflächen selbst zu prüfen.

### Änderungen

- Bereich „Sitzungen“ so geändert, dass neue Aufgaben über eine +-Schaltfläche in der Kopfzeile gestartet werden und Bots als Zeilen mit ihrem Status erscheinen.
- Anfrageprotokoll so geändert, dass Dauern in Sekunden, angefragte und antwortende Modelle bei ersetzten Anfragen (#306) sowie API-Listenpreise für Abonnements angezeigt werden.
- Benachrichtigungen oben rechts so geändert, dass sie über Installationen, App-Updates, Nutzungslimit-Pausen, abgelaufene Anmeldungen und ungespeicherte Unterhaltungen informieren.
- To-do-Listen so geändert, dass sie ausstehende, laufende, abgeschlossene und verworfene Aufgaben erfassen und blockierte Schritte den Fortschrittsring nicht mehr rot färben.
- Seitenbereiche und die Studio-Galerie angepasst, um einheitliche Abstände, Stile für leere Zustände sowie Überblendungen am oberen und unteren Rand zu teilen.

### Fehlerbehebungen

- Einfrieren, Ruckeln oder Abstürze der App bei Speicherüberlastung während intensiver Vorgänge wie der Codesuche behoben (#308).
- Behoben, dass eine App-Update-Installation noch laufende Arbeiten unterbrach (#308).
- Behoben, dass Claude eine Nachricht ignorierte, die nach einem Durchgang ohne Antwort gesendet wurde, als wäre sie eine Tool-Ausgabe.
- Behoben, dass Hintergrund-Worktree-Prüfungen unter Windows nach jedem App-Start zwei Minuten dauerten.
- Behoben, dass Plugin-Updates ohne jede Abschlussmeldung abgeschlossen wurden (#307).
- Behoben, dass Kontext-Popovers auf Mobilgeräten verdeckt wurden (#309) und lange Zeitstempel ihre Spalte im Anfrageprotokoll überragten (#310).
- Behoben, dass das Drücken von `F2` in der Sitzungseingabe die aktive Sitzung nicht umbenannte.
- Behoben, dass Trefferzähler in Ordnern mit Zahlen und Bindestrichen im Namen vollständige Pfade anstelle von relativen anzeigten (#304).

## v1.4.4 - 2026-11-02

Tab „Anfrageprotokoll“ unter Nutzung, Live-Seitenbereiche für Sub-Agenten, Sitzungsverlauf-Navigation und erweiterte Optionen für benutzerdefinierte Anbieter hinzugefügt.

### Neue Funktionen

- **Anfrageprotokoll** — Tab „Anfrageprotokoll“ unter Nutzung hinzugefügt, der Anfragen nach Zeitraum, Status und Modell filtert und Token, Kosten, Dauer und Status anzeigt (#300).
- **Sub-Agenten-Seitenbereich** — Öffnen von Sub-Agenten aus dem Agenten-Fenster oder der Eingabeliste hinzugefügt; klappt mit `Ctrl+B` ein und hält beendete Sitzungen lesbar.
- **Sitzungsnavigation** — Vor- und Zurück-Navigation durch Sitzungen und Editor-Positionen mit `Ctrl/Cmd+[` / `]`, `Alt+Left`/`Right` und Maustasten hinzugefügt (#289).
- **Optionen für benutzerdefinierte Anbieter** — Erweiterte JSON-Parameter, eigene HTTP-Header und OpenRouter-Routing-Strategien (Auto, Price, Speed, Latency) in Einstellungen → Modelle hinzugefügt (#231).
- **Zoom-Tastenkürzel** — Skalieren der Desktop-Oberfläche in 5-%-Schritten von 85 % bis 150 % mit `Ctrl/Cmd+=`, `Ctrl/Cmd+-` und `Ctrl/Cmd+0` hinzugefügt (#286).

### Änderungen

- Computer Use angepasst, um Element-Deltas zu übertragen, OCR-Ergebnisse wiederzuverwenden und Hintergrund-Scrollen sowie Tastenkombinationen an Mixdog-Fenster ohne Fokusverlust zu senden.
- Mixy angepasst, um lösbare Anfragen direkt zu beantworten, Aufgaben nur bei Nennung oder Fortführung an andere Bots zu übergeben und sonst Sub-Agenten einzusetzen.
- Fragen übergebener Sitzungen zwischen Chats synchronisiert, sodass das Beantworten, Schließen oder Ablaufen beide Karten gleichzeitig abschließt.
- Erinnerungsverwaltung angepasst, um ausdrückliche Präferenzen direkt zu speichern und bei vorgeschlagenen Einträgen oder unklarem Projektbereich eine Bestätigung einzuholen.
- Das Desktop-Bot-Maskottchen so geändert, dass es nur erscheint, wenn es in den Einstellungen aktiviert wird.
- Bots-Seite so geändert, dass die Agenten-Gruppe standardmäßig ausgeblendet ist; sie lässt sich über das ⋯-Menü aktivieren, frühere Auswahlen bleiben erhalten.
- To-do-Liste über dem Eingabefeld angepasst, um die Lesbarkeit zu verbessern: Die Notiz jedes Eintrags steht nun in einer eigenen Zeile darunter.

### Fehlerbehebungen

- Mehrfache Abschlusskarten und Fortschrittszeilen bei Übergabeketten behoben, sodass nun genau eine Karte und eine Fortschrittszeile pro Antwort erscheinen.
- Hintergrundläufe (Erinnerungszyklus, Websuche), die ihren Prompt als Sitzungsnamen im Anfrageprotokoll anzeigten, behoben; sie zeigen nun ihre Aktion mit einem Intern-Tag.
- Behoben, dass Explore bei ausschließlicher Konfiguration von OAuth-Modellanbietern nicht gestartet werden konnte (#301).
- Behoben, dass Aufgaben außerhalb von Git-Repositorys fehlschlugen, wenn die Standard-Worktree-Einstellung aktiv war (#297).
- Behoben, dass beim Entfernen eines Plugins über Links innerhalb des Plugin-Ordners externe Dateien gelöscht werden konnten, sowie Windows-`EPERM`-Dateisperren bei Updates behoben (#296).
- Behoben, dass Zeitpläne und Webhooks archivierter Bots im deaktivierten Zustand auslösten oder nach der Wiederherstellung nicht reaktiviert wurden.
- Behoben, dass lautlose Hintergrund-Terminalbefehle fälschlicherweise als fehlerfrei galten, wenn sie über den Fortschrittsschwellenwert hinaus hingen.
- Absturz des In-App-Browsers beim Entfernen eines Iframes während eines aktiven Befehls behoben.
- Behoben, dass Computer Use nach Texteingaben Folgeaktionen verweigerte oder Maustasten beim Not-Aus gedrückt blieben.
- Behoben, dass eine endgültig gelöschte Sitzung wieder auftauchte, wenn die App direkt danach geschlossen wurde.

## v1.4.3 - 2026-10-31

Einstellungen für Worktrees und Bereinigung von Branches hinzugefügt, Ziel-Aufgaben (Goals) durch Sitzungs-To-do-Listen ersetzt und anpassbare Eingabefeld-Stile eingeführt.

### Neue Funktionen

- **Worktree-Einstellungen** — Einstellungen → Worktrees mit Speicherplatzanzeige, Aktionen zum Öffnen und Löschen sowie automatischer Bereinigung nach 15 Worktrees oder 30 ungenutzten Tagen hinzugefügt.
- **Worktree-Branch-Aktionen** — Die Aktionen Neuer Branch, Neuer Worktree und Bereinigen mit Such-Hervorhebung zur Fußzeile des Branch-Menüs hinzugefügt; Bereinigen bleibt deaktiviert, wenn nichts sicher gelöscht werden kann.
- **Sitzungs-To-do-Liste** — Sitzungs-To-do-Liste als Ersatz für Ziel-Aufgaben hinzugefügt, die den Live-Fortschritt von Agenten anzeigt und letzte Aufgaben sowie Ziele beim Schließen bewahrt.
- **Eingabefeld-Stile** — Eingabefeld-Stile Einfach, Standard und Ausführlich in den Einstellungen mit Live-Vorschau, responsiver Leiste und optionaler Bestätigung bei Antworten hinzugefügt (#270, #276).
- **Delegationseinstellungen** — Dedizierte Seite Einstellungen → Delegation für Orchestrierungsanweisungen und direktes Bearbeiten der Ausgabestil-Anweisungen mit Zurücksetzen auf Standard hinzugefügt (#291).
- **Sub-Agenten für Routinen** — Auswahl eines ausführenden Sub-Agenten mit eigenem Modell für geplante Aufgaben und Webhooks hinzugefügt.
- **Import aus Claude Desktop Cowork** — Import von Unterhaltungen aus Claude Desktop Cowork hinzugefügt, wobei mit Stern markierte Unterhaltungen zuerst aufgeführt werden (#283).
- **Pfadlinks im Chat** — Öffnen von Pfadlinks überall auf dem PC aus dem Chat hinzugefügt: Ordner öffnen sich als Stammordner im Dateifenster, vorschaufähige Dateien in Visualize (#277).
- **Bildgesten auf Smartphones** — Zoom per Auf- und Zuziehen, Verschieben und Doppeltippen für Bilder im Chat und in Visualize auf Smartphones hinzugefügt (#275).
- **Fast-Aufruf-Nutzung** — Eigene Zeile zur Aufschlüsselung der Fast-Aufrufe eines Modells mit responsiven, für Smartphones optimierten Nutzungstabellen hinzugefügt (#288).
- **Automatischer Sitzungslebenszyklus** — Automatische Archivierung inaktiver Sitzungen nach 7 Tagen und Löschung nach 90 Tagen während Leerlaufzeiten hinzugefügt.
- **Benachrichtigungspause bei PC-Nutzung** — Pausieren von Smartphone-Push-Benachrichtigungen hinzugefügt, während dieser PC aktiv genutzt wird.

### Änderungen

- Tool-Aktivitätszeilen fassen wiederholte Aktionen nun in gezählten Bezeichnungen mit Aufgabennamen wie „Worktree-Verwaltung ×4“ zusammen.
- An beliebiger Stelle vorgenommene Einstellungs- und Prompt-Änderungen greifen im nächsten Durchlauf, ohne Sitzungen neu zu starten oder den Cache zu brechen.
- Die Websuche wird sofort geladen, ohne Verzögerung durch Tool-Aufrufe, was Suchabfragen beschleunigt.
- Das Wischen zum Schließen des Remote-Browsers auf Smartphones greift nur noch am linken Randstreifen, um versehentliches Schließen bei Interaktionen zu verhindern.
- Die Anzeige der Token-Nutzung des Agenten im Eingabefeld aktualisiert sich nun innerhalb von etwa einer Sekunde nach jedem Modellaufruf.
- Die Garbage Collection im Leerlauf bereinigt nun auch externen Pufferspeicher, was den Speicherbedarf des Daemons senkt.
- Das Zeitlimit eines Goals wurde auf eine reine Obergrenze umgestellt; Agenten beenden die Arbeit nach der Verifizierung, statt die gesamte Zeitspanne zu nutzen, und `--time-mode` wurde entfernt.

### Fehlerbehebungen

- Nicht gespeicherte Durchläufe gehen nach Abstürzen oder Neustarts dank dauerhafter Übergabe und Checkpoint-Wiederherstellung nicht mehr verloren.
- Absturz des Desktop-Renderers beim Loslassen der Maustaste nach dem Markieren von Text behoben.
- Neuaufbau des Verlaufs und erneutes Abspielen von Animationen beim Wechseln von Sitzungen behoben, indem kürzlich geöffnete Unterhaltungen geladen bleiben.
- Fehler behoben, durch den stockende Ziele Leerlaufzeit auf das Budget anrechneten, Benachrichtigungen wiederholten oder bestehende Ziele ohne Bestätigung ersetzten.
- Ablauf von Konnektor-Anmeldungen nach einer Stunde durch Anforderung von Refresh-Tokens behoben und Kontowechsel bei wiederverwendeten Namen verhindert (#285).
- Fehler behoben, durch den Plugin-Aktualisierungen unter Windows beim Umbenennen von Ordnern mit `EPERM`-Dateisperren fehlschlugen (#284).
- Installationsfehler behoben, bei denen Skripte von onnxruntime-node während des Embedding-Bereinigens entfernt wurden (#282).
- Hängenbleiben des Erinnerungsdiensts beim Start durch verwaiste PostgreSQL-Sperren nach unerwartetem Prozessende behoben (#278).
- Fehler behoben, durch den reCAPTCHA und Authentifizierungs-Widgets im In-App-Browser fehlschlugen, indem Chrome-kompatibler Speicherzugriff gewährt wird.
- Fehler behoben, durch den Berichte von Sub-Agenten den Lead bei Unterbrechungen durch Erinnerungen, Warteschlangen-Eingaben oder spätere Fehler nicht erreichten.
- Fehler behoben, durch den Computer Use bei langsamen Bildschirmlesevorgängen den Eingabe-Host neu startete oder Beobachter bei kurzen Eingabepausen als defekt meldete.
- Fehler behoben, durch den die Erinnerungssuche bei gemischten Abfragen koreanische Inhaltswörter verlor, und Scan nach exakten Begriffen optimiert.
- Fehler behoben, durch den Weblinks und gestreamte Browser-Tabs auf gekoppelten Smartphones nicht auf mobile Bildschirme passten oder nicht in Visualize öffneten.
- Überlappung der Farbzeilen in den Einstellungen mit Beschreibungen auf schmalen Fenstern behoben und Überschreiben gleichzeitiger Anweisungsänderungen verhindert (#287).
- Fehler behoben, durch den die Ausführung von `npm ci` in einem Worktree das `node_modules` des Haupt-Checkouts leert; jeder Worktree installiert nun eigene Abhängigkeiten.
- Fehler behoben, durch den das erneute Senden einer fehlgeschlagenen Aufgabe (etwa in Ordnern ohne Worktree-Unterstützung) bis zum Neustart „could not be resumed“ wiederholte (#279).
- Fehler behoben, durch den Git- und Office-Dokument-Tools unter Windows fehlschlugen, wenn der Pfad des temporären Sitzungsordners zu lang wurde.
- Fehler behoben, durch den bei den Vertex AI-Modellen Gemini 4 Argon und Gemini 3.8 Flash die Steuerung für den Reasoning-Aufwand fehlte; die Auswahl (Low, Medium, High) wird nun angezeigt und mit der Anfrage gesendet (#292).

## v1.4.2 - 2026-10-29

Das Agenten-Harness wurde mit Explore, einem eigenen Erkundungsagenten, und einer gründlicheren Überprüfung durch den Skill Test Suite verbessert; hinzu kommen Vertex AI und mehrere Konten pro Konnektor.

### Neue Funktionen

- **Explore** — Optionaler Nur-Lese-Erkundungsagent, dem der Lead mehrere Codefragen auf einmal übergeben kann; das Modell lässt sich unter Workflows → Integrierte Agenten auswählen.
- **Test Suite-Skill** — Integrierter Skill zum Schreiben, Ausführen, Untersuchen und Aufräumen der Tests eines Projekts hinzugefügt.
- **Vertex AI** — Vertex AI mit Gemini, Claude und offenen Modellen hinzugefügt; die Anmeldung erfolgt per Dienstkontoschlüssel, gcloud-Login oder Express-Mode-API-Schlüssel (#249).
- **Mehrere Konten in einem Konnektor** — Ein Konnektor kann nun mehrere Konten enthalten; Agenten nutzen das zuletzt verwendete Konto, sofern kein anderes angegeben wird.
- **Eigene Anbieter-Schlüssel und Header** — Zusätzliche API-Schlüssel hinzugefügt, die einspringen, wenn das Kontingent eines Schlüssels erschöpft ist, sowie eigene HTTP-Header für jede Anfrage (#233, #239).
- **Konnektor-Tool-Berechtigungen für Bots** — Pro Tool die Optionen Auto, Genehmigung nötig und Deaktiviert für jeden Konnektor im Profil eines Bots hinzugefügt (#264).
- **Genehmigung über den Bot auf dem Bildschirm** — Die Anfrage samt Schaltflächen Zulassen und Ablehnen wird nun direkt in der Sprechblase des Bots auf dem Bildschirm angezeigt.
- **Alle Hintergrundbefehle beenden** — `/stop` zum Beenden aller Hintergrundbefehle einer Sitzung sowie `/shells` und `/mcp login` in der Desktop-App hinzugefügt.

### Änderungen

- Agenten beheben bei einer fehlgeschlagenen Prüfung nun die Ursache, statt sie einfach erneut auszuführen, das Zeitlimit zu erhöhen oder sie zu überspringen.
- Regelmäßige Bot-Check-ins und das Vorwärmen des Prompt-Caches sind standardmäßig ausgeschaltet.
- Desktop-App und CLI folgen nun dem System-Proxy, wobei in der Desktop-App PAC-Skripte und Ausnahmen pro Adresse angewendet und lokale sowie LAN-Adressen direkt verbunden werden.
- Tool-Aktivitätszeilen zeigen die verstrichene Zeit nur noch an, solange ein Befehl tatsächlich läuft.
- Wenn ein Agent abgebrochen wird, weil er keinen Fortschritt mehr macht, wird nun eine `stall_abort`-Zeile in `history/tool-failures.jsonl` geschrieben, damit sich ein fälschlich gestoppter Agent melden lässt.
- Git startet unter Windows nun `git.exe` direkt und zeichnet Änderungen pro Durchlauf mit weniger Prozessen auf, wodurch Durchläufe, Rückgängigmachen/Wiederholen und Git-Tool-Aufrufe schneller ablaufen.

### Fehlerbehebungen

- Behoben: Das Beenden von Befehlen unter Windows wurde korrigiert — Kindprozesse liefen nach Stopp, Trotzdem freigeben, einem Zeitlimit oder dem Schließen einer Sitzung weiter, ein Hintergrundbefehl konnte beim Beenden hängen bleiben, und ein unabhängiger älterer Prozess konnte fälschlich für einen übrig gebliebenen Prozess gehalten werden (#259). Jeder Befehl läuft nun in einem eigenen Windows-Job; mit `MIXDOG_SHELL_ALLOW_BREAKAWAY=1` kann ein Befehl Prozesse außerhalb davon starten.
- Behoben: In Gruppenräumen wiederholte jeder Bot „konnte nicht antworten“, wenn das Nutzungslimit erreicht war; nun stoppt der Raum einmalig und nennt den Grund.
- Behoben: In den Sitzungsansichten ließen sich lange oder komprimierte Sitzungen nicht bis zur ersten Nachricht zurückscrollen, es erschien „Sitzung nicht verfügbar“, während andere Sitzungen große Aktualisierungen sendeten, und der Sitzungen-Drawer auf dem Smartphone öffnete die Bots-Seite statt den Chat.
- Behoben: Nur als komprimierte Dateien gespeicherte Codex-Unterhaltungen ließen sich nicht importieren (#262).
- Behoben: Bei der Konnektor-Anmeldung trat wiederholt der Fehler „Unrecognized client_id“ auf, wenn der Dienst die Registrierung von Mixdog vergessen hatte (#269).
- Behoben: Lange Anmelde-URLs wurden in der TUI abgeschnitten; mit `Ctrl+Y` lassen sie sich nun kopieren (#261).
- Behoben: Auf ausgelasteten Windows-PCs startete die Spracheingabe nicht oder das Speichern von Einstellungen und Sitzungen schlug fehl.
- Behoben: Tabellenzellen mit chinesischem oder japanischem Text ragten über den Tabellenrahmen hinaus.
- Behoben: Bei Vertex AI-Modellen fehlte die Auswahl der Servicestufe (Standard, Flex, Priority), und eingereihte Flex-Anfragen wurden nach einer Minute abgebrochen (#271).
- Behoben: Ein einzelnes fehlgeschlagenes Auslesen des Fortschritts hielt den Aktivitäts-Timer an, sodass der Agent fälschlich wegen fehlenden Fortschritts gestoppt wurde.
- Behoben: `verify` in Computer Use brach unabhängig von `timeout_ms` nach 2 Sekunden ab und wartete unnötig, wenn sich der Text eines Fensters mit erhöhten Rechten nicht auslesen ließ (#274).

## v1.4.1 - 2026-10-27

Anmeldung über SSH, Fehler bei der Einrichtung des PC-Zugriffs sowie das Anhalten von Agenten bei Anthropic-Modellen behoben und eine Ansichtsumschaltung für nebeneinanderliegende Visualize-Tabs hinzugefügt.

### Neue Funktionen

- **Anmeldung ohne Browser** — Gerätecode-Anmeldung für ChatGPT und Grok hinzugefügt, wobei die Anmelde-URL oder der Code bei SSH oder ohne Bildschirm im TUI-Panel angezeigt wird (#242).
- **Visualize-Ansichtsumschaltung** — Ansichtsumschaltung zur Zoom-Pille eines nebeneinanderliegenden Visualize-Tabs hinzugefügt, um beide Bereiche oder jeweils einen anzuzeigen.
- **APK-Installation aus dem Chat** — Öffnen einer heruntergeladenen APK im Android-Paket-Installationsprogramm anstelle des Freigabedialogs hinzugefügt (#241).

### Änderungen

- Bots so geändert, dass sie einen anderen Bot über dessen bot id erreichen, wenn sie an diesen senden, ihn lesen oder überprüfen.
- Die Seitenleiste, Ungelesen-Punkte und das Starten von Agenten so geändert, dass sie bei langen Sitzungslisten schneller reagieren.

### Fehlerbehebungen

- Behoben: Die Einrichtung des PC-Zugriffs schlug auf PCs fehl, deren Laufwerkstammverzeichnis eine Nur-Vererbungs-Berechtigung aufweist, und es wird angezeigt, warum eine Genehmigung nicht abgeschlossen wurde (#251).
- Behoben: Agenten bei Anthropic-Modellen wurden als inaktiv angehalten, während sie nachdachten oder eine große Datei schrieben (#248).
- Behoben: Agenten auf benutzerdefinierten Responses-Routen wurden vor ihrer ersten Ausgabe als inaktiv eingestuft (#244).
- Behoben: Computer Use, Browser Use und Anmelde-Callbacks schlugen auf einigen PCs mit dem Fehler „bad port“ fehl.
- Behoben: Die Auswahl eines Hauptmodells beim Anbieter eines Fallbacks schlug mit „duplicate route provider“ fehl.
- Behoben: Beim automatischen Wechsel zu einem Fallback-Modell wurden alle MCP-Tools auf einmal gesendet.
- Behoben: Importierte Claude- und Codex-Unterhaltungen verloren den früheren Verlauf, Titel oder Seiten, und ihre Tool-Nutzung wurde als eingeklappte Aktivitätszeilen dargestellt (#245).
- Behoben: Verwaiste Worktrees blieben zurück und der Standard-Branch wurde in einen verwalteten Worktree übernommen (#247).
- Behoben: Ein Bot wurde nach Beendigung seiner delegierten Arbeit weiterhin als arbeitend angezeigt, und bei einer komprimierten Sitzung fehlte der Fertig-Punkt.
- Behoben: Der Prompt-Cache wurde nach einer unterbrochenen Anfrage oder einem Neustart neu aufgebaut.
- Behoben: Eine Tabelle oder ein Codeblock am Ende einer Antwort verlor ihren unteren Rahmen, und bei schmalen Smartphone-Tabellen ging der Zellenabstand verloren.

## v1.4.0 - 2026-10-27

Fernarbeit über Ihr Smartphone zusammen mit Browser Use und Computer Use verbessert sowie das Agenten-Harness optimiert, um überflüssige Prüfungen zu überspringen und Aufgaben schneller abzuschließen.

### Neue Funktionen

- **Remote-PC-Bildschirm** — Anzeigen und Steuern Ihres PC-Bildschirms von Ihrem Smartphone über eine direkte WebRTC-Verbindung mit Sondertasten und einer Status-Pille auf dem PC hinzugefügt.
- **PC-Zugriff** — Optionaler Zugriff auf Administratorabfragen, den Sperrbildschirm und `Ctrl`+`Alt`+`Del` von Ihrem Smartphone hinzugefügt, einmalig in der Computer Use-Einrichtung oder mit Ihrem Windows-Passwort genehmigt.
- **Browser-Live-Ansicht** — Streaming des In-App-Browsers auf Ihr Smartphone über WebRTC hinzugefügt, wobei übernommene Seiten an Ihren Bildschirm angepasst werden und direktes Tippen über Ihre Smartphone-Tastatur möglich ist.
- **Benachrichtigungssteuerung** — Gerätespezifische Benachrichtigungseinstellungen, Gesprächsstummschaltungen, Ruhezeiten und Fehlerbenachrichtigungen unter Einstellungen → Benachrichtigungen hinzugefügt, mit Zulassen bei Genehmigungsbenachrichtigungen (#221, danke an @dislight1123).
- **Von Bots delegierte Arbeit** — Eine Live-Zeile pro Aufgabe unter der Antwort für Arbeiten hinzugefügt, die ein Bot delegiert, die den Fortschritt anzeigt und es Ihnen ermöglicht, Fragen im Chat zu beantworten.
- **Gespeicherte Anmeldungen** — Automatische Anmeldung mit gespeicherten Logins und Einmalcodes unter Einstellungen → Authentifizierung hinzugefügt, ohne dass das Modell die Geheimnisse jemals sieht.
- **Chrome-Login-Import** — Import gespeicherter Chrome-Logins einschließlich neuerer App-gebundener verschlüsselter Anmeldungen in die überarbeitete Anmeldeseite mit einem Schalter für Gespeichert/Angemeldet bleiben hinzugefügt.
- **Anmeldung über Ihre E-Mail** — Öffnen von Anmeldelinks und Ausfüllen von Codes aus Ihrer verifizierten E-Mail hinzugefügt, wobei gespeichert wird, welchen Identitätsanbieter jede Website verwendet hat.
- **Gespeicherte Logins in Chrome und Edge** — Automatisches Ausfüllen gespeicherter Logins durch Computer Use in Ihrem eigenen Chrome oder Edge hinzugefügt, ohne sie dem Modell offenzulegen.
- **Prompt-Cache-Aufwärmen** — Automatisches Prompt-Cache-Aufwärmen für Anthropic-Modelle unter Einstellungen → Kontext hinzugefügt, das Ihre Rückkehrgewohnheiten lernt und Bots vor geplanten Ausführungen vorwärmt.
- **Weitere Google-Verbindungen** — Verbinden weiterer Google-Konten mit Gmail, Calendar und Drive hinzugefügt, mit Auswahl des Kontos pro Anfrage und klarer Anmeldeaufforderung.

### Änderungen

- Agenten so geändert, dass sie einmal nach allen Bearbeitungen statt während der Aufgabe verifizieren, unabhängige Tool-Aufrufe gemeinsam ausführen und Fortschritts-Updates kurz halten.
- Einstellungen in vier Bereiche aufgeteilt: Grundlagen, KI-Verhalten, Integrationen und Support.
- Das Sitzungsmenü so geändert, dass Sie auswählen können, welche Seitenleistenabschnitte angezeigt werden sollen.
- Tippen, Sitzungs- und Tab-Wechsel, Suche, Einstellungen, Seitenpanels, Terminal und Änderungen so geändert, dass sie sich sofort öffnen, mit flüssigeren Statusanimationen.
- Genehmigungen aus von Bots delegierten Sitzungen so geändert, dass sie in jedem Chat erscheinen, der auf sie wartet, mit demselben Wortlaut und denselben Tasten auf jeder Genehmigungskarte.
- Sitzungs- und Bot-Zeilen so geändert, dass sie ein bernsteinfarbenes Dreieck für ein Warten auf Genehmigung, ein Fragezeichensymbol für eine Frage und die Anzahl wartender Arbeiten anzeigen.
- Bot-Aufgabensitzungen und Sub-Agenten so geändert, dass sie einen eigenen Ungelesen-Punkt tragen, der zusammen mit dem Chat gelesen wird, an den sie berichten.
- Ein gekoppeltes Smartphone so geändert, dass es Dateien auf dieselbe Weise wie der PC liest, in der Vorschau anzeigt, herunterlädt und öffnet.
- Die `@`-Dateiauswahl so geändert, dass kurze, flache Pfade zuerst aufgeführt werden, mit kürzlich bearbeiteten Arbeiten geöffnet wird und Dateien in verknüpften Ordnern gefunden werden (#228, danke an @reeves-ai-lch).
- Visualize so geändert, dass Seiten aus jedem lokalen Ordner geöffnet werden und Indexseiten nach ihrem Ordner benannt werden.
- Das Nutzungs-Popup und die angeheftete Nutzungsleiste so geändert, dass jedes Limit als eine Zeile über einer Leiste in voller Breite angezeigt wird.
- Das shell-Tool so geändert, dass es ein optionales Arbeitsverzeichnis akzeptiert und Pausen von 2 Sekunden oder mehr ablehnt.
- Agenten-Terminalausführungen und Browser-Seiten so geändert, dass sie ihren Tab auf dem PC und gekoppelten Geräten anzeigen, direkt geöffnet aus Transkriptzeilen.
- Browser Use so geändert, dass Hintergrundseiten pro Sitzung begrenzt und nach Beendigung eines Durchgangs geschlossen werden.
- Wiederholungs-Wartezeiten so geändert, dass sie einen festen Grund und einen Live-Countdown anstelle des reinen Fehlertexts anzeigen.
- Bot-Chats so geändert, dass keine Karte mit geänderten Dateien unter einer Antwort angezeigt wird, weit auseinanderliegende Nachrichten getrennt werden und sich Übergabe und Zeit eine Zeile teilen.
- Die Sprachenliste so geändert, dass Koreanisch unter seinem eigenen Namen angezeigt wird.
- Mixys regelmäßigen Check-in so geändert, dass er standardmäßig stündlich ausgeführt wird, wobei das Intervall unter Einstellungen → Bots gewählt werden kann.
- Die Smartphone-App so geändert, dass sie sich direkt mit Ihrem PC verbindet, wenn das Netzwerk es zulässt, und automatisch auf das Relay zurückgreift.
- Seitenpanels so geändert, dass sie sich eine gemeinsame Breite teilen, die von 280 bis 1160 Pixel anpassbar ist.
- Das Smartphone-Seitendock so angepasst, dass es sich durch Wischen an beliebiger Stelle auf dem Sheet schließt, und Drawer-Zeilen sowie das Textschimmern flüssiger animiert werden.

### Fehlerbehebungen

- Behoben: Das Split-Pane-Layout ging verloren, wenn der lokale Speicher der App zurückgesetzt wurde.
- Behoben: Panel-Kanten, Trennlinien und Farben verschoben sich beim Öffnen oder Schließen eines Seitenpanels.
- Behoben: Der Inhalt des Smartphone-Drawers verschwand, während er zugeschoben wurde.
- Behoben: Der angeheftete Bot verließ das rechte Ende des Eingabefelds nach dem Schließen eines Seitenpanels, und Chats sanken beim Betreten um eine Zeile nach unten.
- Behoben: Die Zeile eines Bots drehte sich nicht oder zeigte keine Ungelesen-Punkte an, während seine Aufgabensitzungen arbeiteten.
- Behoben: Beim Klicken auf eine Desktop-Benachrichtigung blieb die Seitenleiste auf der vorherigen Sitzung stehen oder tat bei ausgeblendetem Fenster nichts.
- Behoben: Das Beantworten einer Fragekarte am Ende eines Chats verhinderte, dass das Transkript der Antwort folgte.
- Behoben: Mit einem expliziten Modell erstellte Aufgabensitzungen schlugen mit „service is not defined“ fehl.
- Behoben: Mixys regelmäßiger Check-in wurde ausgeführt, während die Desktop-App noch verwendet wurde.
- Behoben: Computer Use tippte in Fenster, die sich selbst in den Vordergrund drängten, und schrieb in schreibgeschützte oder deaktivierte Felder.
- Behoben: Gespeicherte Passwörter länger als 4.096 Zeichen wurden abgeschnitten, und Geheimnisse kürzer als vier Zeichen blieben in Chats unmaskiert.
- Behoben: Ein eingereihter Wiederholungsversuch eines fehlgeschlagenen Durchgangs sowie die Skill-Auswahl einer Routine gingen nach einem Neustart verloren (#229, danke an @22nsuk).
- Behoben: Die automatische Kontingentfortsetzung über SSH las das Serverkontingent anstelle des PC-Kontingents aus, wenn der PC die Anmeldung hielt (#232, danke an @22nsuk).
- Behoben: `Option`+`Left`/`Right` bewegte sich in Textfeldern unter macOS nicht wortweise (#230, danke an @wudys).
- Behoben: Die Kontextauswahl eines Agentenprofils wurde nicht beibehalten (#226, danke an @22nsuk), und Cursor schlug bei gespeicherten Kontextkonflikten fehl (#225, danke an @22nsuk).
- Behoben: Eine wartende Aufgabensitzung wurde als blockiert angezeigt, und ein deaktiviertes Konnektorkonto konnte nicht wieder aktiviert werden.
- Behoben: Bei einem Fehler wegen abgelaufener Anmeldung ging der Wiederholungsversuch verloren, und das Browser-Panel zeigte nach Schließen der letzten Seite eine leere Seite an.
- Behoben: Das Klicken auf einen Anhang in einer langen oder komprimierten Unterhaltung schlug mit „This conversation has no such attachment.“ fehl.
- Behoben: Das Smartphone-Agenten-Panel zeigte einen doppelten Profil-Titel über seinen eigenen Tabs an.
- Behoben: Die Ansicht „Änderungen“ des Seitenpanels trug den Titel Profil, nachdem dort zuletzt das Profil eines Bots geöffnet war.
- Behoben: Die Sitzungsliste und der Chat auf Android-Smartphones froren nach schnellem Scrollen ein und sprangen anschließend.
- Behoben: Seitenleisten-Abschnittsüberschriften blieben nach einem Klick hervorgehoben, und ihr Spinner wurde ausgeblendet, während die Menüschaltfläche angezeigt wurde.
- Behoben: Beim Komprimieren einer Unterhaltung gingen aktuelle Skills und Regeln verloren, anstatt sie aus den aktiven Quellen neu aufzubauen.
- Behoben: Mixy erschien nach einer fehlgeschlagenen Startprüfung von selbst, las Check-ins vor und verschwand dann (#243, danke an @Jichiro-S).
- Behoben: Bestehende Sitzungen ignorierten aktuelle Komprimierungseinstellungen, und Forks wurden zu früh komprimiert (#237, danke an @22nsuk; #238, danke an @skywhale345).
- Behoben: Bots baten im Chat darum, ein CAPTCHA oder einen Anmeldeschritt zu lösen, anstatt Ihnen die Seite zu übergeben.

## v1.3.5 - 2026-10-24

Emoji-Reaktionen, regelmäßige Check-ins und SSH-Server-Modell-Logins hinzugefügt, mit verifizierten Google-Konnektoren, Drawer-Wischgesten auf dem Smartphone und umfassenden Fehlerbehebungen.

### Neue Funktionen

- **Emoji-Reaktionen** — Bot-Emoji-Reaktionen auf Benutzernachrichten mit einem Schalter unter Einstellungen → Allgemein → „Reaktionen“ hinzugefügt.
- **Regelmäßige Check-ins** — 30-minütige Hintergrundprüfungen unter Einstellungen → Profil hinzugefügt, bei denen Ihr Hauptbot aktive Sitzungen überprüft und nur aufwacht, wenn etwas Aufmerksamkeit erfordert.
- **SSH-Server-Anmeldungen** — Ausführen von Modellen über die eigenen Anbieter-Anmeldungen eines SSH-Servers und Festlegen einer privaten Schlüsseldatei beim Verbinden hinzugefügt (#204).
- **Google-Konnektoren** — Integrierte Google Kalender- und Drive-Konnektoren mit verifizierter Anmeldung hinzugefügt, die alle Berechtigungen anfordern und Gmail weiterhin über App-Passwörter betreiben.
- **Wisch-Navigation auf dem Smartphone** — Horizontales Wischen an beliebiger Stelle auf dem Smartphone zum Öffnen der Sitzungsliste oder des Dateien-Docks hinzugefügt.

### Änderungen

- Office-Vorschauen so geändert, dass sie bei fehlendem LibreOffice über Microsoft Office gerendert werden, Installationen sofort erkannt werden und nach dem Passwort für geschützte Dateien gefragt wird.
- Zeitpläne, Bots, Räume und Lead-Sitzungen so geändert, dass sie über ihre Menüs umbenannt werden können, wobei einmalige Laufzeiten erhalten bleiben.
- Linux-Geheimnisspeicher so geändert, dass er auf geschützte lokale Dateien zurückgreift, wenn kein Schlüsselbund verfügbar ist, und erklärt, warum Schlüssel nicht gelesen werden können (#204).
- Bot-Chats so geändert, dass der Austausch mit anderen Sitzungen inline angezeigt wird, und ein Klick auf die Sprechblase des Hauptbots diese schließt.
- Die App so geändert, dass sie schneller öffnet, indem Chat und Sitzungsliste angezeigt werden, bevor Agenten laden, und das Zurückwechseln zu einer kürzlichen Sitzung diese nun sofort anzeigt.

### Fehlerbehebungen

- Behoben: Ausgeschaltete Raum-Bots nahmen weiterhin an Spielzügen teil; sie werden nun bei direkter Ansprache deutlich benannt (#215).
- Behoben: Genehmigungskarten stahlen beim Tippen im Eingabefeld den Fokus; in der Smartphone-Sitzungsliste wird nun eine Markierung für ausstehende Browser-Genehmigungen angezeigt.
- Behoben: Lange Tool-Ausgaben auf dem Smartphone konnten über Vollständige Ausgabe anzeigen nicht geladen werden, und geöffnete Chats blieben an Ladeskeletten hängen.
- Behoben: Beim Wechseln zwischen Sitzungen wurde ein laufender Entwurf im Eingabefeld an den falschen Chat gesendet (#217).
- Behoben: Rechtsklick- und Zeilenmenüs schlossen sich unerwartet, sobald ein Hintergrund-Agent aktualisiert wurde oder das Transkript scrollte.
- Behoben: Die automatische Browser-Anmeldung schlug bei CAPTCHA-Abfragen oder Worker-Abstürzen fehl; die Browser-Identität bleibt nun über Cloudflare-Prüfungen hinweg konsistent.
- Behoben: Defekte Emoji-Surrogatpaare führten zu Fehlern bei Modellanfragen; vollständige Kontingentfenster wurden isoliert, sodass sie nur betroffene Modelle blockieren (#209).
- Behoben: Beendete Agenten wurden beim Schließen als abgebrochen markiert; Definitionen können nun direkt an Ort und Stelle bearbeitet werden (#211, #216).

## v1.3.4 - 2026-10-23

Scrollen auf dem Smartphone behoben, das stoppte oder sprang, sowie Modelllisten mit fehlenden Anbietermodellen und während des Antwort-Streamings wackelnde Tabellen korrigiert.

### Fehlerbehebungen

- Behoben: Ein schnelles Wischen auf Android stoppte auf halbem Weg in der Sitzungsliste, auch direkt nach der Rückkehr zur App.
- Behoben: Das Hochscrollen in einem Chat auf Android stockte oder sprang auf halbem Weg.
- Behoben: Tabellen wackelten seitlich, während in einem Coding-Chat eine Antwort gestreamt wurde.
- Behoben: Das Stop eines Raums übersah die Antwort, Genehmigung oder Nachricht eines Mitglieds, die kurz danach abgeschlossen wurde (#201).
- Behoben: Auf einer Fragekarte ausgewählte Optionen gingen verloren, wenn die Antwort über das Eingabefeld erfolgte (#202).
- Behoben: Ein Sub-Agent startete nicht, wenn dessen Modell über seinen Anzeigenamen angegeben wurde (#203).
- Behoben: Agenten forderten Sie auf, ihre beendeten Sub-Agenten zu schließen, anstatt sie selbst zu schließen.
- Behoben: Modelllisten im Agenten-Editor, Bot-Profil und Eingabefeld zeigten keine Modelle von OpenCode Go, OpenRouter und anderen Anbietern an (#205).

## v1.3.3 - 2026-10-22

12/24-Stunden-Zeiteinstellung, ältere Office-Anhänge und das Einklappen langer Einfügungen hinzugefügt, mit flüssigerem Scrollen auf dem Smartphone, stabilerer Komprimierung sowie umfassenden Fehlerbehebungen für Räume und Bots.

### Neue Funktionen

- **Zeitformat** — Einstellungen → Allgemein → „Zeitformat“ (Smartphone: Einstellungen → Anzeige) hinzugefügt, um Zeiten als System, 12-Stunden oder 24-Stunden anzuzeigen.
- **Ältere Office-Anhänge** — Senden von `.xls`-, `.doc`- und `.ppt`-Dateien hinzugefügt; sie werden über LibreOffice konvertiert, wenn die Office-Funktion installiert ist (#163).
- **Lange Einfügungen** — Einklappen von Einfügungen mit mehr als 1.000 Zeichen im Eingabefeld sowie das Einklappen gesendeter Nachrichten mit mehr als 20 Zeilen hinter „Mehr anzeigen“ hinzugefügt (#186).
- **Alle in einem Raum** — `@all` zur Adressierung aller Raummitglieder sowie die Nennung eines Raummitglieds aus einer anderen Sitzung hinzugefügt, um es zu erreichen (#164, #180).
- **Neue Aufgabe ohne Projekt** — `Ctrl+Alt+N` hinzugefügt, um eine neue Aufgabe zu öffnen, die an kein Projekt gebunden ist (#185).
- **Alle Nutzungskonten** — Aufklappen aller angemeldeten Konten im Nutzungspanel und der Aktivitätsleiste hinzugefügt.
- **Bildeingabe pro Modell** — Auswahl „Bildeingabe“ mit Auto/Ein/Aus für jedes benutzerdefinierte Anbietermodell hinzugefügt (#191).
- **Zielleiste** — Fortschrittsring, kompakte reine Zählerleiste und Inline-Stopp-Bestätigung zur Zielleiste hinzugefügt.

### Änderungen

- Sitzungsliste so geändert, dass Sub-Agenten- und archivierte Sitzungen ausgeblendet werden; inaktive Sub-Agenten-Sitzungen werden nach 3 Tagen archiviert und nach 30 gelöscht (#165).
- Modellwechsel eines Bots so geändert, dass er ab dem nächsten Durchgang für seine offenen Chats gilt (#166).
- Bot-Genehmigungen so geändert, dass nur in den eigenen Chats des Bots gefragt wird, während Raummitglieder den Regeln ihres Stamm-Chats folgen (#167).
- Mixys Aussehen auf zwei herabhängende Ohren und einen dicken Schwanz mit hellerer Spitze geändert.
- Position des Hauptbots auf ein einzelnes Dropdown in den Einstellungen umgestellt, eine freie Platzierung hinzugefügt und das hochgeladene Bild angezeigt (#178, #179).
- Agenten-Sitzungen in der Seitenleiste so geändert, dass nur der Modellname angezeigt wird, und die Aufgaben-Sitzung eines Bots als einzelne Ergebnis-Karte dargestellt wird.
- Coding-Antworten so geändert, dass sie Wort für Wort erscheinen, mit abgeschlossenen Tool-Gruppen in der Vergangenheitsform und der Statuszeile am Ende.
- Benutzerdefinierte Anbieter so geändert, dass ihr registrierter Name in Modellauswahl, Nutzung, Workflows und Hinweisen angezeigt wird.
- Konnektoren mit mehreren Konten, wie etwa drei Gmail-Konten, so geändert, dass sie als eine Zeile und ein Symbol angezeigt werden.
- Antippen einer Benachrichtigung so geändert, dass die Sitzung bei ihrer neuesten Nachricht geöffnet wird.
- Smartphone-Browser-Tabs so geändert, dass sie direkt gekoppelt werden, statt die Anleitung zum Hinzufügen zum Startbildschirm anzuzeigen.
- Android-Benachrichtigungssymbol auf das Mixdog-Zeichen geändert.

### Fehlerbehebungen

- Behoben: Das Hochscrollen auf dem Smartphone stoppte auf halbem Weg oder sprang, wenn ältere Nachrichten geladen wurden.
- Behoben: Tippen und Ziehen erreichten das Browser-Panel nicht, wenn Mixdog von einem iPhone oder iPad aus ferngesteuert verwendet wurde.
- Behoben: Agentenberichte, Tool-Ergebnisse und spät geladene MCP-Tools gingen nach dem Komprimieren einer Unterhaltung verloren.
- Behoben: Die Unterhaltung folgte einer langen Antwort nicht mehr oder löste das Folgen, sobald Text angetippt wurde.
- Behoben: Der Ungelesen-Punkt blieb bei einem Chat bestehen, der im Seitenbereich gelesen wurde.
- Behoben: Das Bearbeiten einer vorherigen Nachricht verwarf deren Anhänge, und Rückspulungen ignorierten den späteren Verlauf (#186).
- Behoben: Offene Unterhaltungen erkannten aktivierte oder deaktivierte Agenten nicht (#184).
- Behoben: Antworten stoppten am Ausgabelimit und eine fehlerhafte Bewertung des Reasoning-Aufwands blieb fehlerhaft (#183).
- Behoben: Ein entfernter Bot setzte seine Arbeit in Räumen und Unterhaltungen fort (#180).
- Behoben: Bots umgingen das Bot-zu-Bot-Limit über Hintergrundaufgaben.
- Behoben: Ein fehlgeschlagenes Einstellungs-Backup verdrängte intakte Backups vorzeitig (danke an @22nsuk).
- Behoben: Windows Computer Use verlor Bildschirmelemente während eines Snapshots (#173, danke an @22nsuk).
- Behoben: Die Erinnerungssortierung lehnte Klassifikator-Antworten ab, die Zeilenbereiche auflisteten (#170, danke an @134634623).
- Behoben: Staging von Git-Änderungen in Dateien, die nicht UTF-8 sind (#177).
- Behoben: Das Maskottchen wurde nicht angezeigt, wenn sein Bild keine Größe hatte.

## v1.3.2 - 2026-10-21

Designs und Foto-Skins, das Hauptbot-Overlay sowie den Wechsel des Workflows und des Delegationsmodus mitten in der Unterhaltung hinzugefügt, zusammen mit Windows-Codesignierung und umfassenden Fehlerbehebungen für Kompaktierung, Genehmigungen und Anhänge.

### Neue Funktionen

- **Designs** — Einstellungen → Design hinzugefügt, um System, Dunkel oder Hell, einen von vier bewegten Foto-Skins oder ein eigenes Foto oder kurzes Video sowie Schriftart und Textgröße auf einem Bildschirm auszuwählen.
- **Hauptbot-Overlay** — Hauptbot hinzugefügt, der über dem Eingabefeld der PC-App sitzt und Antworten in einer Sprechblase anzeigt, die bei langen Antworten selbstständig durch die Seiten blättert; klicken Sie darauf, um eine Nachricht zu senden, oder per Rechtsklick für Größe, Positionsanheftung und Einstellungen. Wählbar unter Einstellungen → Bots.
- **Fallback-Modelle** — Fallback-Modelle für Lead, den Hauptbot und Bot-Profile hinzugefügt, die zum nächsten Modell wechseln, wenn eines sein Nutzungslimit erreicht.
- **Workflow- und Delegationswechsel** — Wechsel des Workflows und des Delegationsmodus über das Modellmenü während einer Unterhaltung hinzugefügt; gilt ab dem nächsten Durchgang nur für diese Unterhaltung.
- **Intelligente Komprimierung** — Einstellungen → Kontext → „Modell für Komprimierungszusammenfassungen“ mit Intelligent, Maintainer oder Unterhaltungsmodell hinzugefügt. Intelligent ist der Standard.
- **Basis für automatisches Reasoning** — Einstellungen → Allgemein → „Basis für automatisches Reasoning“ hinzugefügt, um den Aufwand auszuwählen, an dem sich Auto orientiert.
- **Bilderzeugung** — Bilderzeugung in Studio mit OpenRouter- und NanoGPT-Bildmodellen hinzugefügt.
- **Position des Seitenpanels** — Option unter Einstellungen → Allgemein hinzugefügt, um das Seitenpanel rechts, unten oder automatisch zu platzieren.
- **Layout der Bots-Seite** — Ziehen von Bots zum Neuanordnen, Anzeigen oder Ausblenden des Hauptbots, der Bots, Räume und Agenten über das Menü `…` hinzugefügt, und ein zentraler Ort für laufende Aufgaben.

### Änderungen

- Windows-Installer und App werden nun mit Codesignatur versehen, wodurch Windows-Sicherheitswarnungen und Fehlalarme von Antivirenprogrammen reduziert werden.
- Genehmigungen für browser-use von OS-Fenstern auf Genehmigungskarten im Chat umgestellt, und Datei-Uploads fragen jetzt ebenfalls nach.
- Genehmigungskarten zeigen nun den anfragenden Bot und eine einzeilige Frage, lassen sich mit einem Klick ablehnen und werden beim Warten niemals von selbst abgelehnt.
- Genehmigungsanfragen von Sub-Agenten erscheinen jetzt auch im Haupt-Chat, mit „Sitzung öffnen“, um direkt dorthin zu springen.
- Bot-Profile listen nun auf „Immer erlauben“ gesetzte Elemente auf und erlauben es, diese einzeln auf „Nochmals fragen“ zurückzusetzen.
- Zeitpläne und Webhooks fragen nun beim Speichern einmal nach und nicht erneut während der Ausführung; Zahlungen und endgültiges Löschen laufen niemals unbeaufsichtigt.
- Ein verknüpftes Smartphone kann Bot-Berechtigungen und Konnektoren nur noch einschränken, niemals erweitern.
- Ein deaktivierter Bot bleibt auf der Bots-Seite als „Aus“ erhalten, damit er wieder eingeschaltet werden kann, und lässt sich separat in der Seitenleiste ausblenden (#153).
- Sub-Agenten werden nun durch Klick auf das Gesicht oder Rechtsklick auf „Sub-Agenten anzeigen“ statt über einen Pfeil ausgeklappt.
- Im Modellwähler wurde der Schalter für „Automatisches Reasoning“ entfernt und Auto an den Anfang der Aufwandsliste gesetzt.
- Der Modellwähler öffnet sich nun direkt unter seiner Zeile, und benutzerdefinierte Anbieter zeigen den ihnen zugewiesenen Namen.
- Bot-Räume angepasst, damit Bots natürlich sprechen, statt sich jedes Mal gegenseitig zuzustimmen; ohne Maintainer-Modell antwortet jeder erwähnte Bot einmal.
- Nachrichten zwischen Bots zeigen nun den sendenden und empfangenden Bot, und das Hin und Her zwischen Bots wurde auf drei Wechsel beschränkt.
- Benachrichtigungen über Bot-Antworten auf PC und Smartphone verwenden nun den Namen des Bots oder Raums als Titel.
- Die Git-Schaltfläche des Eingabefelds öffnet nun den Git-Tab, in dem „PR erstellen“, „Commit · Push“ und „Committen“ jeweils über eine eigene „Ausführen“-Schaltfläche verfügen.
- Die Karte am Aufgabenende zeigt nur noch Vorschaubilder von Dateien an, die in der Antwort verlinkt oder im Seitenpanel geöffnet wurden.
- Das Scrollen so geändert, dass sich die Ansicht nur beim Scrollen bewegt und neuen Antworten erst wieder folgt, wenn das Ende erreicht ist; auf einmal eintreffende lange Antworten beginnen bei ihrer ersten Zeile.
- Ein langsamer MCP-Server verzögert die erste Antwort um höchstens 3 Sekunden; später verbundene Tools stehen ab dem nächsten Durchgang bereit.
- Streaming-Antworten so geändert, dass sie in kleinen Schritten mit einem kurzen Einblenden neuer Wörter erscheinen, sodass Text nicht mehr in Blöcken aufspringt.
- Anheften von Agenten auf der Bots-Seite über das Rechtsklickmenü hinzugefügt sowie „Beendete Agenten behalten“ im Menü `…` für 1 Stunde, 1 Tag, 7 Tage oder Dauerhaft.
- „Unbegrenzt“ zum automatischen Leeren inaktiver Sitzungen hinzugefügt.
- Die Token- und Kostenzeile im Agentenfenster hält ihren Platz nun von Beginn an frei, sodass sich die Ansicht nicht mehr verschiebt.
- Anleitung des Setup-Tools angepasst, damit die KI beim Erstellen oder Bearbeiten eines Skills dessen Trigger-Zeile (`when_to_use`) festlegen kann.

### Fehlerbehebungen

- Behoben: Anthropic-Chats mit einem großen Bild oder PDF schlugen wiederholt mit „attachmentReference: Extra inputs are not permitted“ fehl.
- Behoben: Das Anhängen mehrerer PDFs blockierte den Chat durch Überschreiten des Kontextfensters; große Anhänge verbleiben auf diesem PC und nur benötigte Teile werden gelesen (#150).
- Behoben: Aus Word, Excel oder dem Browser kopierter Rich Text wurde als Bild angehängt (#135).
- Behoben: Ungesendete Anhänge verschwanden nach dem Besuch einer anderen Sitzung (#139).
- Behoben: Leads Modell und Reasoning-Aufwand änderten sich jedes Mal, wenn eine neue Aufgabe geöffnet wurde (#149).
- Behoben: Claude Opus 5.5 antwortete am Ende langer Aufgaben auf Englisch statt auf Koreanisch; Lead und Bot-Abschlussantworten erfolgen nun auf Koreanisch.
- Behoben: Einstellungs- und Kontodateien wurden nach einem erzwungenen Herunterfahren beschädigt, wodurch Anmeldungen und Einstellungen verloren gingen; sie werden nun aus der letzten intakten Kopie wiederhergestellt (#151).
- Behoben: Das Erstellen oder Bearbeiten von Dateien in Synchronisationsordnern wie NAVER MYBOX schlug mit EPERM fehl (#138).
- Behoben: Die Modellliste blieb nach der Anmeldung bei OpenCode Go leer (#141).
- Behoben: Eine unterbrochene Installation der code-tidy-Engine blieb hängen und installierte nie erneut; der Fehler wird nun gemeldet und die Installation pro Engine wiederholt (#152).
- Behoben: Das Speichern eines benutzerdefinierten Anbieters mit einer langsamen Modellliste schlug mit einem Timeout fehl.
- Behoben: Das Starten einer neuen Aufgabe kehrte zu einem leeren Bildschirm zurück.
- Behoben: Die Liste abgeschlossener Sub-Agenten verschwand nach dem Neustart der App oder des Hintergrunddienstes.
- Behoben: Sub-Agenten bei vom Hauptbot übergebenen Aufgaben meldeten vor dem Abschluss eine Zwischenantwort als Ergebnis.
- Behoben: Aufgaben, die auf Genehmigung warteten, wurden als festgefahren angezeigt oder durch einen Timeout abgebrochen.
- Behoben: Sub-Agenten übernahmen Kontext-, Reasoning-Aufwands- und Geschwindigkeitseinstellungen des Haupt-Chats und ignorierten die Maintainer-Einstellung.
- Behoben: Eine auf einmal eintreffende lange Antwort sah für einen Moment leer und blass aus.
- Behoben: Eine angehaltene Eingabe in der Warteschlange wurde nach der Wiederherstellung erneut ausgeführt (#142, danke an @22nsuk).
- Behoben: Shell-Jobs, deren Beendigung nie bestätigt wurde, wurden als abgeschlossen behandelt (#133, danke an @22nsuk).
- Behoben: Laufende Aufgaben verloren ihren Schutz, wenn der Datensatz des Arbeitsbereichs beschädigt war (#117, danke an @22nsuk).
- Behoben: Cursor-Modelle verloren Toolaufruf-IDs und festgefahrene Tool-Übergaben endeten nie (#156, danke an @22nsuk).
- Behoben: Die Tippanzeige in Bot-Räumen endete nie und mitten während der Antwort gesendete Nachrichten gingen verloren.
- Behoben: Der Hinweis „results omitted“ erschien im Chat eines Bots nicht, wenn sich viele Routine-Ergebnisse ansammelten.
- Behoben: Der Zähler ungelesener Nachrichten in der Bots-Liste zählte auch Toolaufrufe mit.
- Behoben: Abschlussbenachrichtigungen für andere Sitzungen erschienen nicht, während die App im Vordergrund sichtbar war.
- Behoben: Die Sitzungsliste sprang auf Smartphones, wenn sich ihre Reihenfolge beim Scrollen änderte, und iPhone-Einstellungsblätter schlossen sich nicht beim Tippen außerhalb.
- Behoben: E-Mail-Links in Antworten reagierten beim Anklicken nicht.
- Behoben: PreToolUse-Hooks wurden bei später wieder geöffneten Sitzungen übersprungen, etwa beim Folgezug eines Agenten (#161).
- Behoben: Die GitHub-Anmeldung blieb bei „GitHub-Anmeldung wird gestartet…“ hängen (#162).
- Behoben: Das Reasoning-Niveau zeigte nach der Auswahl eines anderen Werts weiterhin Auto an (#131).
- Behoben: Die Vollbild-Schaltfläche von Videos im Seitenpanel reagierte nicht (#160, danke an @Deno2026).
- Behoben: Die App zeigte „Object has been destroyed“ an, wenn ihr Fenster bei aktivem Hauptbot-Overlay geschlossen wurde.
- Behoben: Ein langsamer Git-Befehl führte dazu, dass sich die App erneut mit ihrem Hintergrunddienst verband und Live-Sitzungsaktualisierungen kurzzeitig verlor.

## v1.3.1 - 2026-10-20

Ein Stabilisierungs-Patch für Probleme, die seit 1.3.0 aufgetreten sind, mit einem verbesserten Beurteiler für den Reasoning-Aufwand.

Wir bitten um Entschuldigung, dass das Update auf 1.3.0 bei einigen Benutzern Workflow-Daten zurückgesetzt hat.

### Änderungen

- Während einer laufenden Aufgabe gesendete Nachrichten so geändert, dass sie sofort im Chat erscheinen, mit **Jetzt senden**, bis sie gelesen werden; die Warteschlange über dem Eingabefeld entfällt.
- Genehmigungskarten für externe Aktionen so geändert, dass sie nur erscheinen, wenn ein Bot sendet, postet oder löscht; Coding-Sitzungen fragen nicht mehr nach.
- Repräsentativen Bot und Lead so geändert, dass sie getrennte Modelle behalten, und das Senden ohne Modell die Modellauswahl öffnet, statt automatisch eines auszuwählen.
- Bots und Agenten so geändert, dass sie Anhänge und erstellte Dateien weitergeben, wenn sie sich gegenseitig Aufgaben übergeben.
- visualize-Karten auf eine Karte pro Aufgabe geändert, die die geöffneten Seiten als Miniaturbilder zusammenfasst.
- Bestätigungsdialoge wie beim Löschen vom Windows-Standard auf Dialoge umgestellt, die zum App-Design passen.
- Modellauswahl und Kontextanzeige aus dem Eingabefeld von Bot-Räumen entfernt.
- GitHub so geändert, dass es kein Konnektor mehr ist; es verwendet direkt die angemeldete GitHub CLI.
- Fehlerhinweise angepasst, um bei nicht verfügbarem Modell oder ungültigem Schlüssel eine klare Fehlermeldung statt der Rohmeldung anzuzeigen.
- Ausgabestile so angepasst, dass Antworten je nach Inhalt Absätze, Tabellen oder Listen wählen.
- tok/s des Eingabefelds so geändert, dass das Warten auf das erste Token mitgezählt wird, passend zum Nutzungsfenster.
- Automatischen Reasoning-Aufwand so geändert, dass der Auto-Reasoning-Bewerter v7 verwendet wird, der häufiger als v6 mit Referenzbewertungen übereinstimmt.

### Fehlerbehebungen

- Behoben: Das Speichern der Modelloptionen von Lead schlug mit „model selection contains an unsupported field“ fehl (#132).
- Behoben: Bot-Chats schlugen mit „provider message prefix changed outside compaction“ fehl.
- Behoben: Nach der Aktualisierung auf 1.3.0 war das Lead-Modell leer; es übernimmt nun das in einer neuen Aufgabe zuletzt verwendete Modell, und Bots behalten das Modell, mit dem sie gechattet haben.
- Behoben: Ältere benutzerdefinierte Agenten wurden nach der Aktualisierung auf 1.3.0 als Bots angezeigt.
- Behoben: Die Persona des repräsentativen Bots floss in Coding-Sitzungen ein.
- Behoben: Der repräsentative Bot erstattete nach der Übergabe von Aufgaben an eine andere Sitzung keinen Bericht; Berichte werden nun auch nach einem Neustart fortgesetzt.
- Behoben: Vom repräsentativen Bot erstellte Agent-Aufgabensitzungen öffneten sich mit leerem Modell („Modell auswählen“).
- Behoben: Beim Wechsel zur Bots-Seite wurde der Hauptbereich durch den Chat des repräsentativen Bots ersetzt.
- Behoben: Das Eingabefeld nahm nach dem Löschen eines Bot-Raums keine Eingaben mehr an.
- Behoben: Agenten wechselten nicht zum nächsten Modell, wenn das erste sein Nutzungslimit erreichte.
- Behoben: Auf dem Smartphone wurde endlos geladen, wenn der verbundene PC ausgeschaltet war; es meldet nun, dass keine Verbindung möglich ist, und erlaubt einen erneuten Versuch (#134).
- Behoben: Das Scrollen auf dem Smartphone stockte oder sprang, während frühere Nachrichten geladen wurden.
- Behoben: Das visualize-Panel öffnete sich auf dem Smartphone nur langsam.
- Behoben: Gemini 4 Argon schlug bei Anmeldung über Antigravity mit 404 fehl.

## v1.3.0 - 2026-10-20

Neues Bot-System, Unterstützung für weitere Konnektoren wie Gmail per App-Passwort und eine stabilere Client-App.

### Neue Funktionen

- **Bot-Chats** — Messenger-artige Bot-Chats mit dauerhaften eigenen Verläufen, anpassbaren Bot-Profilen und dem standardmäßigen repräsentativen Bot Mixy hinzugefügt.
- **Gruppenräume** — Gruppenräume hinzugefügt, in denen mehrere Bots zusammenarbeiten, mit `@`-Erwähnungen, Weiterleitung von Anhängen an adressierte Bots und leichter Moderator-Steuerung über das Maintainer-Modell.
- **Genehmigungskarten für externe Aktionen** — Genehmigungskarten für das Senden von Nachrichten, E-Mails, Beiträgen, Zahlungen und Löschungen hinzugefügt, die vor der Ausführung genaue Details anzeigen.
- **Routinen in Bot-Chats** — Ausführung von Zeitplänen und Webhooks als direkte Gesprächszüge im Chat des jeweiligen Bots hinzugefügt.
- **Einrichtungsassistent** — Ersteinrichtungs-Leitfaden mit rollenbasierten Modellempfehlungen und Erkennung des Abonnementplans hinzugefügt.
- **Konnektoren** — Konnektoren für externe Dienste hinzugefügt, darunter Gmail per App-Passwort, damit Bots mit Ihren Konten arbeiten können.

### Änderungen

- PC-Eingabefeld zu einer einzeiligen Eingabeleiste geändert, die bei längeren Prompts mitwächst.
- Lange Sitzungslisten und lange Transkripte so geändert, dass sie flüssiger scrollen.
- Sitzungs-Diff-Ansichten so geändert, dass unveränderte Zeilen eingeklappt und Banner für fehlende Dateien entfernt werden.
- Smartphone-App-Updates so geändert, dass sie im Hintergrund heruntergeladen werden, mit Statusanzeige in den Einstellungen und der Aktivitätsleiste.
- Visualize-Seitenleiste so angepasst, dass sie sich über denselben Bereich wie das Browser-Panel verbreitern lässt.
- Routinen so geändert, dass eigene Modell- und Workflow-Felder entfallen und die Einstellungen des besitzenden Bots verwendet werden.

### Fehlerbehebungen

- Behoben: Das Scrollen des Smartphone-Transkripts stockte, wenn ein gestreamtes Wort während des Ziehens ausblendete.
- Behoben: Wartende Nachrichten und ihre Anhänge gingen nach einem Neustart verloren oder wurden übersprungen (#119, danke an @22nsuk).
- Behoben: Einstellungen wurden aus einer älteren Sicherung wiederhergestellt, wenn zwei Speichervorgänge gleichzeitig erfolgten (#120, danke an @22nsuk).
- Behoben: Shell-Befehle galten nach fehlgeschlagenem Start oder Abbruch als beendet, obwohl Kindprozesse noch liefen (#124, danke an @22nsuk).
- Behoben: Die Suche listete dieselbe Datei unter verschiedenen Pfadschreibweisen doppelt (#118, danke an @22nsuk).
- Behoben: Die Sitzungsliste sprang beim Favorisieren, Entfernen aus den Favoriten oder Löschen einer Sitzung (#129, danke an @oh1701).

### Sonstiges

- Schnittstellenübersetzungen für alle unterstützten Sprachen aktualisiert.

## v1.2.6 - 2026-10-18

Der Desktop verbraucht im Leerlauf nun weniger Ressourcen und wechselt Sitzungen schneller, Shell-Befehle wechseln nach 60 Sekunden in den Hintergrund, und die Modellverwaltung sowie die Anmeldung bei OpenCode Go sind neu.

### Neue Funktionen

- **Modellverwaltung** — Einstellungsseite zum Favorisieren und Ausblenden von Modellen hinzugefügt, plus ein Rechtsklick-Menü in der Modellauswahl.
- **OpenCode Go-Anmeldung** — Anmeldung bei OpenCode Go mit Ihrem OpenCode-Konto hinzugefügt; ersetzt den alten API-Schlüssel.

### Änderungen

- Desktop so geändert, dass er im Leerlauf weniger CPU verbraucht und Sitzungen schneller wechselt.
- Shell so geändert, dass Befehle nach 60 Sekunden in den Hintergrund verschoben werden; Abschlussbenachrichtigungen enthalten nun den Exit-Code und die Ausgabe.
- Anbieterlisten so geändert, dass bei fehlgeschlagenem Laden von Modellen der Grund statt einer leeren Liste angezeigt wird, und Link zu API-Schlüsseln bei verbundenen Anbietern hinzugefügt.
- Archivieren oder Löschen einer aktiven Sitzung so geändert, dass zunächst um Bestätigung gebeten wird (#109).
- Antworten so geändert, dass sie kürzer zu lesen sind und Ergebnisse, Ursachen sowie Entscheidungen gruppieren; Tabellen werden nun umbrochen, anstatt seitlich zu scrollen.

### Fehlerbehebungen

- Behoben: Das Backend geriet unter hoher Agenten-Last ins Stocken und startete sich selbst neu, wodurch laufende Agenten abbrachen.
- Behoben: Beim Abbrechen blieben Kindprozesse und Server weiterhin aktiv (#115).
- Behoben: Lange eingefügte Texte waren schwer zu lesen oder zu bearbeiten (#110), und die Eingabe eines einfachen `/` im Eingabefeld schlug fehl (danke an @oh1701).
- Behoben: Der Shell-Bestätigungsdialog schob seine Schaltflächen aus dem Bildschirm (#114) und leere `.git`-Ordner blockierten Aufgaben (#108).
- Behoben: Abgeschlossene Agenten fehlten in den Gesamtwerten der Agenten-Nutzung (#99, danke an @22nsuk).
- Behoben: Anhänge gingen beim Laden verloren, und ein fehlgeschlagener Agent markierte seinen gesamten Sitzungs-Tab als fehlgeschlagen.
- Behoben: Jeder Durchlauf schlug mit „Workspace activity cannot be verified“ fehl, nachdem ein Absturz das Workspace-Ledger beschädigt hatte.
- Behoben: Abgelaufene Konten-Abklingzeiten wurden nicht wiederholt (#106), Einstellungssicherungen verloren Originale (#105) und unlesbare Nutzungshistorie blockierte die Gesamtwerte (#103), danke an @22nsuk.

## v1.2.5 - 2026-10-18

Smartphones verbinden sich jetzt schneller und ohne Popups, der Desktop wird auch bei vielen ausgeführten Agenten nicht mehr langsamer, und Streaming-Antworten werden flüssiger angezeigt.

### Änderungen

- Smartphone-Verbindungen so geändert, dass sie sich ohne Popups oder Countdowns automatisch wiederverbinden; ein kleiner Punkt wird nur bei längeren Unterbrechungen angezeigt.
- Streaming-Antworten so geändert, dass sie Wort für Wort mit sanftem Einblenden erscheinen, ohne Sprünge durch unvollständiges Markdown; Codeblöcke erscheinen direkt mit ihrem Inhalt.
- Agent-Status so geändert, dass bis zum Öffnen des Ergebnisses Done und danach Idle angezeigt wird.
- Zweigmenü so geändert, dass es über eine `…`-Schaltfläche oder per Rechtsklick geöffnet wird; auf Smartphones durch langes Drücken auf einen Branch.
- Visualize-Seiten auf Smartphones so geändert, dass sie wie auf dem Desktop direkt ohne Run-Aufforderung geöffnet werden.
- Nutzungsbereich und Zusammenfassung auf der Composer-Insel so angepasst, dass ihre Höhe beim Laden von Zahlen beibehalten wird.
- Android-Installations-QR-Code so geändert, dass die App direkt heruntergeladen wird.

### Fehlerbehebungen

- Behoben: Gesendete Nachrichten und Antworten wurden nach einem Neustart der App erst wieder in der Unterhaltung angezeigt, nachdem diese erneut geöffnet wurde (#113, danke an @oh1701).
- Behoben: Der Desktop pausierte für jeweils etwa eine Sekunde, sobald mehr als 256 Agent-Sitzungen vorhanden waren.
- Behoben: Smartphone-Anfragen mussten hinter langsamen Nutzungs- und Git-Lesevorgängen auf dem Desktop warten.
- Behoben: Smartphones wurden getrennt, während der Desktop ausgelastet war, und die erste Verbindung nach dem Öffnen der App dauerte über 10 Sekunden.
- Behoben: Smartphones blieben dauerhaft bei „Allowed. Connecting…“ stehen oder zeigten „Request expired“ an, nachdem der PC die Verbindung genehmigt hatte.
- Behoben: Ein Smartphone fragte nach dem Start erneut nach einer Genehmigung, wenn die gespeicherte Anmeldung verloren gegangen war.
- Behoben: Smartphones erschienen während eines PC-Neustarts als verbunden, während bei jeder Nachricht ein Timeout auftrat.
- Behoben: Gekoppelte Smartphones wurden dauerhaft getrennt, wenn der PC seine Verbindungsidentität nicht lesen konnte.
- Behoben: Eine einzelne langsame Dateipfadprüfung blockierte alle anderen Smartphone-Anfragen.
- Behoben: Das Hochscrollen in langen Unterhaltungen stockte, während ältere Nachrichten geladen wurden (#104).
- Behoben: Beim Hochscrollen auf dem Smartphone während einer gestreamten Antwort wurde die Unterhaltung wieder nach unten gezogen.
- Behoben: Überlappende Symbole auf Dateikarten und wiederholte Fehlermeldungen beim Download.

## v1.2.4 - 2026-10-17

Aktualisierung mit Steuerung von Agentensitzungen und Zuweisung von Fallback-Modellen, automatischer Worktree-Vorbereitung, Harness-Ausgabeoptimierung und allgemeinen Leistungsverbesserungen.

### 1. Harness-Verbesserungen: Reduzierte Ausgabe, sauberere Stile und allgemeine Stabilisierung

- Agenten-Abschlussberichte und Fragekarten wurden vereinfacht und die Ausgaben der Git-, Such- und GitHub-Tools reduziert, um Token zu sparen.
- Bereinigung von Hintergrund-Shells und externen Tool-Prozessen wurde stabilisiert und die Kriterien zur Erkennung nicht reagierender Agenten bei langen Aufgaben wurden verbessert.

### 2. Verbesserungen bei der Mediengenerierung

- Stabilität der ChatGPT-Bilderzeugung wurde erhöht, Unterstützung für transparente Hintergründe hinzugefügt und bevorzugte Modelle nach Medientyp können nun fixiert werden.

### 3. Zuweisung von Agenten-Fallback-Modellen

- Unterstützung für Fallback-Modelle hinzugefügt, die der Reihe nach einspringen, wenn das Hauptmodell fehlschlägt, und Modelle können beim Starten von Sub-Agenten nun direkt angegeben werden (#86).

### 4. Worktree-Verbesserungen

- Automatische Paketinstallation und Umgebungseinrichtung beim Erstellen eines neuen Worktrees hinzugefügt und Reaktionszeit des Branch-Menüs verbessert.

### 5. Stabilisierung von Anbieter-Tool-Aufrufen

- Fehler bei der Claude-Denkverarbeitung auf Antigravity behoben, Nutzungsanzeige hinzugefügt und Zuverlässigkeit von Reasoning und Toolaufrufen auf benutzerdefinierten Gateways verstärkt (#79, #94, danke an @22nsuk and @sukjong2002).
- Antigravity-Verbindungen und Wiederholungsversuche stabilisiert und Tool-Ausführung in Cursor- und OpenAI-kompatiblen Umgebungen verbessert.
- Status von auf dem PC registrierten Anbietern kann nun direkt in Remote-SSH-Fenstern überprüft werden (#77, danke an @22nsuk).
- Anthropic- und ChatGPT-Anfragekomprimierung mit sicherem Fallback verbessert, um den Beginn von Antworten zu beschleunigen.

### 6. Überarbeitung der Agenten-Sitzungsverwaltung

- Abgeschlossene Agenten bleiben nun 1 Stunde lang im Panel und die Zusammenfassung der Aufgabenanzahl nach Status sowie Wartehinweise wurden wiederhergestellt.

### 7. Sitzungsverwaltung durch den Lead-Agenten

- Lead-Agenten können nun andere Sitzungen und deren Inhalte einsehen und diese durch Senden von Nachrichten, Abbrechen oder Löschen direkt verwalten.

### 8. Leistungsoptimierungen für Remote und Desktop

- Bei Remote-Wiederverbindungen werden verpasste Inhalte schnell nachgeladen und Streaming-Ruckler sowie Sitzungswechsel auf Mobilgeräten wurden verbessert.
- Die letzten 2 Sitzungen können auf Mobilgeräten nun direkt wieder geöffnet werden und Einfrieren beim Startbildschirm wurde behoben.
- Desktop-Panels, Seitenleiste, Sitzungswechsel sowie Editor- und Einstellungsansichten öffnen schneller und wechseln flüssiger.

### 9. Verbesserungen beim Remote-App-Download

- ZIP-Download für Ordner unter Ausschluss unnötiger Dateien in der Remote-Web-App hinzugefügt und Bereich herunterladbarer Dateien über Chat-Links erweitert.
- Speichern von mobilen Dateien und Aktivieren von Benachrichtigungen verbessert (Dateispeicherung unter Android/iOS greift nach einem App-Update).

### 10. Sonstige Fehlerbehebungen und kleinere Verbesserungen

- Aufruf- und Ratenbegrenzungen für SSH-Remote-Modellverbindungen entfernt (#101).
- Pausierte Goals werden nach einem Nutzungsreset automatisch fortgesetzt und mehrere Fehler im Änderungs-Panel und bei der Befehlsstatusanzeige wurden behoben.
- Blockierung des internen Browsers bei Google-Login und Bot-Prüfungen behoben (#102).

## v1.2.3 - 2026-10-16

Seit der Veröffentlichung nutzen weit mehr von Ihnen Mixdog als erwartet, und wir sind Ihnen aufrichtig dankbar. Einige Teile sind noch instabil, und wir beheben diese so schnell wie möglich. Ihre Issues und Pull Requests haben einen Großteil dieses Releases geprägt. Wenn etwas nicht funktioniert, teilen Sie uns dies bitte über **Einstellungen → Über → Feedback** mit.

Neu beim automatischen Denken? Ein kleines Bewertungsmodell auf Ihrem PC entscheidet für jede Nachricht und jeden Schritt, wie intensiv das Modell nachdenkt. Wie es funktioniert und wie es bei Terminal-Bench 2.1 abgeschnitten hat, lesen Sie unter [Aufwand für automatisches Denken](https://github.com/tribgames/mixdog/blob/main/docs/auto-reasoning-effort.md).

Verschieben eines Chats von der Composer-Insel in einen Worktree, flüssigeres Text-Streaming und ein schnellerer, zuverlässigerer Hintergrunddienst hinzugefügt.

### Neue Funktionen

- **Worktrees von der Insel** — Branch-Abschnitt auf der Composer-Insel hinzugefügt, der einen Chat in einen Worktree verschiebt und nicht committete Änderungen mitnimmt oder zurücklässt.
- **Fragekarten** — Karte für Fragen, die ein Agent an Sie richtet, in der Desktop-App und im TUI hinzugefügt.
- **`/btw`** — `/btw` hinzugefügt, um eine kurze Frage zu stellen, ohne die laufende Aufgabe zu unterbrechen.
- **Sitzungs-Tool** — Tool hinzugefügt, mit dem der Agent die aktuelle Sitzung umbenennen, zusammenfassen, forken und verschieben kann (#14, danke an @hyeon1035298).
- **Mehrere PCs auf Android** — Wechseln zwischen bis zu 16 gespeicherten PCs in der Android-App hinzugefügt (#83, danke an @yupguni).
- **Unterbrochene Bearbeitungen wiederherstellen** — Wiederherstellungsleiste hinzugefügt, die durch Abstürze unterbrochene Dateibearbeitungen anzeigt und diese sicher wiederherstellt oder verwirft (#60, danke an @22nsuk).

### Änderungen

- Streaming-Antworten so geändert, dass sie flüssig bei der Entstehung angezeigt werden, anstatt in zeilenweisen Schüben.
- Beenden, neue Chats und den Änderungen-Bereich so geändert, dass sie deutlich schneller reagieren.
- MCP-Tool-Schemata so geändert, dass sie für jeden Anbieter konvertiert werden, sodass Tools, die in anderen Apps funktionieren, auch in Mixdog funktionieren; ein defektes Werkzeug wird mit einem Hinweis übersprungen.
- Gesamtnutzung so geändert, dass sie ausgeblendet bleibt, wenn ein Anbieter die Nutzung nicht für jeden Aufruf gemeldet hat (#90, #91, danke an @22nsuk).
- Verschieben von Änderungen in einen Worktree so geändert, dass Dateien abgelehnt werden, die Git im Status verbirgt, damit keine Bearbeitung verloren geht.
- Einstellungssicherungen so geändert, dass sie bei jedem Profil verbleiben, sodass die Einstellungen eines Profils niemals von einem anderen überschrieben werden.
- Visualize-Versionsleiste in ein Versionsmenü geändert sowie Umbenennen von Tabs durch Doppelklick und Hervorhebung von Slash-Befehlen hinzugefügt.
- Anbieter-Icons auf die offiziellen Logos umgestellt.
- Automatisches Denken so geändert, dass es auch bei ChatGPT-Anmelderouten ausgeführt wird.

### Fehlerbehebungen

- Behoben: Claude-Modelle auf Antigravity schlugen aufgrund von Tool-Schemata mit HTTP 400 fehl (#80, danke an @ProofPage).
- Behoben: Die Schaltfläche „Neuer Branch“ im Chat führte keine Aktion aus (#85, danke an @oh1701).
- Behoben: Neu gestartete Agenten sahen MCP-Tools in ihrem ersten Durchlauf nicht (#88, danke an @oh1701).
- Behoben: Der Hintergrunddienst fror beim Löschen von Sitzungen ein und gelöschte Sitzungen oder deren Tabs kehrten zurück.
- Behoben: Die Datenbank blieb nach dem Beenden der App manchmal geöffnet.
- Behoben: Die erste Nachricht nach dem Wechseln des Modells eines Chats schlug mit „Session state changed unexpectedly“ fehl.
- Behoben: Die Android-Zurück-Taste schloss die rechte Seitenleiste nicht.
- Behoben: Der Insel-Branch-Name erschien verzögert und verschob das Layout, und Shell-Zeilen flackerten bei Befehlsabschluss.
- Behoben: Die Seitenleiste blieb geöffnet, nachdem ihr letzter Tab geschlossen wurde, und das Visualize-Panel blieb eingeklappt, wenn sich eine Visualisierung öffnete.
- Behoben: Entwickler-Anbieter-Schalter wurden nach dem Einschalten als deaktiviert angezeigt und benutzerdefinierte Anbieterfehler zeigten interne Meldungen.
- Behoben: Das Protokoll sprang, wenn das Eingabefeld seine Höhe änderte.

### Sonstiges

- Desktop-Build-Fehler behoben (#89, danke an @22nsuk).

## v1.2.2 - 2026-10-14

Explizite MCP-OAuth-Anmeldung, Modellwechsel an Ort und Stelle und einzeiliges Kontingent-Banner hinzugefügt.

### Neue Funktionen

- **MCP-Anmeldung** — Explizite OAuth-Anmeldung für MCP-Server mit Statusanzeige, geteiltem Anmeldedialog, Remote-Einfügen und TUI-Befehlen hinzugefügt (#74, danke an @oh1701).
- **Modell an Ort und Stelle wechseln** — Wechseln des Modells eines Chats ohne Starten einer neuen Sitzung sowie Fork im Sitzungsmenü hinzugefügt (#73, #52, danke an @grapefruit0205).
- **Kontingent-Banner** — Einzeiliges Banner über dem Eingabefeld bei Erreichen eines Limits hinzugefügt; Fortsetzen reserviert den nächsten Lauf für den Zurücksetzungszeitpunkt.
- **Dateien-Menü** — Dateien-Zähler auf der Insel zur Erfassung ungespeicherter Sitzungsänderungen mit Änderungen anzeigen und Verlauf löschen hinzugefügt.
- **Chat-Textgröße** — Geräteabhängige Einstellung für die Chat-Textgröße hinzugefügt.

### Änderungen

- Anbieter-Wiederholungsversuche so geändert, dass sie den eigenen Limits und Wartezeiten des jeweiligen Anbieters folgen und die verbleibende Wartezeit mit einer Abbruchmöglichkeit anzeigen.
- Fehlermeldungen so geändert, dass sie Ursache und nächsten Schritt benennen und Wiederholen ausblenden, wenn ein erneuter Versuch nicht hilft.
- Shell-Befehle so geändert, dass sie standardmäßig 10 Sekunden und bis zu 30 Sekunden im Vordergrund verbleiben, bevor sie in den Hintergrund wechseln.
- Desktop-App, automatisches Reasoning und Hintergrunddienst so angepasst, dass sie in langen Sitzungen weniger Polling, Rendering und Speicher beanspruchen.

### Fehlerbehebungen

- Behoben: Der Hintergrunddienst fror alle 30 Minuten für ein bis zwei Sekunden ein.
- Behoben: Abschlussbenachrichtigungen von Agenten gingen verloren, wenn ein Durchlauf mit bereits vorhandener Ausgabe abgebrochen wurde.
- Behoben: Die Composer-Insel zeigte laufende Agenten als untätig oder fertig an.
- Behoben: Der Sitzungswechsel geriet ins Stocken, während auf Änderungsscans anderer Sitzungen gewartet wurde.
- Behoben: Browser-Seitendialoge verließen den Bereich, die Verlassen-Bestätigung wurde nicht abgeschlossen und Tastenkombinationen zum Kopieren im Browser schlugen fehl.
- Behoben: Prompt-Caching bei benutzerdefinierten Responses-Anbietern schlug fehl und übernommene Sitzungsprojekte stimmten nicht mit der Seitenleiste überein (#70, #75, danke an @sukjong2002).
- Behoben: Streaming-Tabellen flackerten, das Protokoll sprang während eines aktiven Durchlaufs und die Kontingentkarte blieb nach dem Anbieterwechsel sichtbar.

### Sonstiges

- Nicht verwendete Helfer entfernt (#67, danke an @22nsuk).

## v1.2.1 - 2026-10-14

Unterhaltungsimport aus Codex und Claude Code, den Command Code-Anbieter sowie `$`-Skill-Erwähnungen hinzugefügt und Computer Use-Eingabebeobachtung, Skill-Skripte, automatisches Denken sowie mehrere Sitzungsprobleme behoben.

### Neue Funktionen

- **Unterhaltungen importieren** — Einstellungen > Allgemein > Unterhaltungen importieren hinzugefügt, um Chats aus Codex und Claude Code auf diesem PC in Mixdog zu übernehmen.
- **Command Code** — Command Code als Anbieter hinzugefügt, der die Anmeldung mit Ihrem Command Code-Konto ermöglicht.
- **Richtlinien zum Kontowechsel** — Manuell, Beim Limit wechseln und Meiste Reserve zuerst für Anbieter mit mehreren Konten hinzugefügt.
- **`$`-Skill-Erwähnungen** — `$` im Eingabefeld und im TUI hinzugefügt, um einen Skill auszuwählen und auf die Nachricht anzuwenden.
- **5-Stunden-Nutzungsbalken** — Option im Nutzungsmenü hinzugefügt, die einen 5-Stunden-Balken neben dem längsten Zeitraum auf der Leiste anzeigt (#66).
- **Karten für Visualisierungs-Feedback** — Composer-Karten für gepinnte Visualisierungen, Auswahlen und Tweaks sowie Pins auf Bildern, Video-Frames und Bereichen hinzugefügt.
- **Goal schließen** — Schaltfläche hinzugefügt, um ein beendetes Goal zu schließen.

### Änderungen

- MCP-Server für Claude Code- und Codex-Plugins so geändert, dass sie sich automatisch verbinden, und Laden von Claude Code-Plugin-Skills hinzugefügt (#58).
- Sitzungsliste so geändert, dass sie aus einer lokalen Datenbank und Caches geladen wird, damit sie schneller öffnet.
- Skills auf SSH-Servern so geändert, dass Modellaufrufe über Ihren PC geleitet werden, sodass der Server keine Anmeldedaten benötigt.
- `@`-Dateierwähnungen so geändert, dass Ordner zuerst aufgeführt werden.
- Symbole für Muse Code und MiMo auf eigene Symbole geändert.
- Miniaturansichten gesendeter Bilder so geändert, dass sie als herunterskalierte Vorschauen auf dem PC und verbundenen Smartphones geladen werden.
- MCP-Tool-Laden, Dateisuchen und Kontospeicherungen so angepasst, dass sie in langen Sitzungen den Hintergrunddienst nicht mehr blockieren.
- Goal-Fortschrittsanzeige so angepasst, dass sie immer fünf Zellen anzeigt.
- Composer-Insel so angepasst, dass sie 12px über der Prompt-Karte liegt, und 14px-Tool-Aktivitätszeilen wiederhergestellt.

### Fehlerbehebungen

- Behoben: Computer Use blieb mit „foreground input observation is unavailable“ nicht verfügbar; verpasste Eingaben zählen nun als Nutzereingaben, Beobachtung erholt sich selbst und Diagnose nennt die Ursache (#66).
- Behoben: Das Hinzufügen eines SSH-Servers in der installierten App blieb dauerhaft bei „Verbindung wird hergestellt…“ stehen; die Server-Lockdatei wird nun mitgeliefert (#69, danke an @victorwon2001).
- Behoben: Chat-Links öffneten den In-App-Browser auf einer leeren `about:blank`-Seite statt des Links (#63).
- Behoben: Gebündelte Skill-Skripte, einschließlich des Skill-Validators, schlugen bei manchen Installationen und Shells fehl (#62).
- Behoben: Neue Aufgaben, die einen gelöschten Workflow gespeichert hatten, starten nun mit Default (#64).
- Behoben: Automatisches Denken wurde in 1.2.0 auf Claude-Routen nicht angewendet, und eine langsame Bewertung führte bei folgenden zu Timeouts.
- Behoben: Gemini-, Anthropic-, OpenAI- und OpenAI-kompatible Anbieter listeten keine Modelle auf, wenn der Schlüssel nach dem Start hinzugefügt wurde.
- Behoben: Eine direkt nach dem Start einer neuen Aufgabe gesendete zweite Nachricht öffnete eine separate Sitzung.
- Behoben: Schnelles Aufwärtsscrollen auf Smartphones stockte und sprang bei der nächsten Berührung weit nach oben.
- Behoben: Der Umbenennen-Editor schloss sich sofort bei Sitzungen, die sowohl in einem Projektordner als auch unter Zuletzt verwendet aufgeführt waren.
- Behoben: Miniaturansichten zeigten in wiederhergestellten Unterhaltungen mit mehreren Bildern das falsche Bild an.
- Behoben: Hook-Befehle erbten interne Laufzeiteinstellungen von Mixdog.
- Behoben: Monitorlose Ausführungen, wie Modellaufrufe aus Skill-Skripten, konnten Muse Code oder MiMo nicht nutzen.
- Behoben: Bestätigungsdialog erschien beim Entfernen eines MCP-Servers oder Plugins nicht.
- Behoben: Die ONNX-Laufzeitumgebung konnte auf Windows-PCs ohne Visual C++-Laufzeit nicht geladen werden; diese wird nun mit der App ausgeliefert.

### Sonstiges

- Übersetzungen in allen 11 Sprachen überprüft.
- Nicht verwendete Helfer entfernt und Desktop-Tests formatiert (#68, danke an @22nsuk).

## v1.2.0 - 2026-10-13

Diese Version führt das Änderungen-Panel und änderungsbezogene Verlaufskarten pro Durchlauf mit Steuerelementen zum Rückgängigmachen und Wiederholen ein, hält den früheren Gesprächsverlauf nach einer Komprimierung lesbar und fügt ein integriertes Visualisierungstool für interaktive UI-Entwürfe und Diagramme hinzu. Remote-Workflows werden durch SSH-Serververbindungen, isolierte Git-Worktree-Sitzungen, Steuerung von Hintergrund-Shells und direkte Dateidownloads auf gekoppelten Smartphones erweitert. Die Benutzeroberfläche bietet zudem kontrastreichere Farben, flüssigeres Scrollen auf Mobilgeräten und flexible Sitzungsorganisation.

### Neue Funktionen

- Nach dem Komprimieren einer Unterhaltung bleiben frühere Nachrichten, Tool-Karten und Diffs oberhalb einer Trennlinie „Unterhaltung komprimiert“ lesbar, anstatt zu verschwinden. Sie dienen nur zur Anzeige (werden nie an das Modell gesendet), werden beim Hochscrollen nach einem Neustart wieder geladen, belegen bis zu etwa 32 MB pro Sitzung (älteste Einträge werden zuerst verworfen), filtern vertrauliche Werte wie der übrige Verlauf und werden mit der Sitzung gelöscht; fortgesetzte Sitzungen verknüpfen den Verlauf, anstatt ihn zu duplizieren. Für Durchläufe vor der Komprimierung stehen Rückgängigmachen, Wiederholen und erneutes Ausführen nicht zur Verfügung.
- Das neue Änderungen-Panel bietet eine fortlaufende Ansicht aller Diffs geänderter Dateien mit Tabs an der Seite: Der Tab „Änderungen“ zeigt alle Dateien, während das Anklicken einer Datei in einer Verlaufskarte nur deren Tab öffnet. Das Panel funktioniert ohne Git über die sitzungseigenen Änderungsprotokolle, hebt Syntax hervor, bricht lange Zeilen um statt horizontal zu scrollen, klappt Dateien beim Klick auf eine Zeile ein oder aus, öffnet Dateien in einem Tab mit `↗`, macht Dateiänderungen mit `↶` rückgängig und listet projektfremde Dateien schreibgeschützt mit vollständigem Pfad im Tooltip auf. Das Schließen des letzten Tabs schließt das Panel.
- Eine Änderungskarte unter jedem Durchlauf zeigt die Anzahl geänderter Dateien, eine Diff-Zusammenfassung mit +N −N Zeilen, eine Schaltfläche zum Anzeigen der Änderungen sowie die Liste bearbeiteter Dateien an.
- Überarbeitete Tool-Karten zeigen die genaue Änderung jedes einzelnen Bearbeitungsschritts anstelle der laufenden Gesamtsumme des Durchlaufs in derselben Diff-Ansicht wie das Änderungen-Panel und zeigen hinzugefügte sowie gelöschte Zeilen bereits während der Ausführung an.
- Ein integriertes Visualisierungstool erstellt Projektentwürfe und Inline-Diagramme (Mermaid, SVG, ECharts, HTML und Markdown) in eigenen Tabs im Seitenbereich. Sie können Elemente untersuchen, Seitenfehler erfassen, angeheftetes Feedback mit Datenauswahlen für die nächste Nachricht hinterlassen, Versionen vergleichen und wiederherstellen sowie Designs als PNG oder PDF exportieren.
- Git-Worktree-Sitzungen ermöglichen das Arbeiten auf isolierten Branches, ohne den aktuellen Arbeitsbereich zu verändern. Ein Branch-Chip über dem Eingabefeld erlaubt das Auswählen oder Erstellen eines neuen Worktree-Branches beim Starten einer Aufgabe mit abgesicherten Zusammenführungen, die Konfliktreste verhindern.
- Verbinden Sie sich über Einstellungen > Verbindung per SSH mit Remote-Servern. Mixdog installiert sich automatisch auf dem Server, öffnet sich in einem eigenen Fenster mit einem Ports-Panel samt Portweiterleitung, Remote-Dateiverwaltung und Terminals und leitet Modellaufrufe über Ihren PC weiter, sodass keine Zugangsdaten auf dem Server liegen müssen.
- Gekoppelte Smartphones können nun vom Assistenten erstellte Dateien und generierte Medien direkt über Chat-Links herunterladen und teilen, inklusive Fortschrittsanzeige, Wiederholungsversuchen und Abbruch (Speichern im Download-Ordner unter Android und über das Share-Menü unter iOS; mit dem nächsten Update der Android-App oder iOS-App) (#40). Gekoppelte Smartphones sind zudem strikt auf registrierte Projekte und in dieser Sitzung erstellte Dateien beschränkt.
- Hintergrund-Shell-Befehle können direkt in der App oder aus der Ferne gestoppt werden. Beendete Befehle bleiben bis zum Schließen aufgelistet, anstatt sofort zu verschwinden, und die Aufgabenübersicht im Eingabebereich klappt inline auf, um laufende Hintergrundbefehle neben Agenten mit kumuliertem Token-Verbrauch und Tool-Aufrufen anzuzeigen.
- Verschieben Sie Sitzungen über das Seitenleistenmenü oder per Drag-and-Drop in ein anderes Projekt, ohne den Ordner auf der Festplatte zu verschieben; Sitzungen in Unterordnern und Worktrees eines Projekts werden automatisch darunter gruppiert.
- Seitenbereiche auf Smartphones (Browser, Terminal, Änderungen und Vorschau) nutzen dieselbe Kopfzeile wie auf dem PC, inklusive Tabs, Menü zum Wechseln von Panels und Schließen-Schaltfläche. Im mobilen Browser öffnet `+` einen neuen Tab im Seitenbereich dieser Sitzung, und Tabs lassen sich wie am PC wechseln und schließen (erfordert die aktualisierte PC-App).
- Im Chat gesendete Bilder behalten nach einem Neustart ihre Miniaturansichten, und Karten für Visualisierungen sowie HTML-Dateien zeigen eine echte visuelle Vorschau der Seite, die lokal in einer isolierten Sandbox ohne Netzwerkzugriff für Dateien innerhalb des Projekts gerendert wird.
- Der Eingabebereich listet aktive Agenten im selben Format wie das Agentenfenster auf und blendet den Shell-Bereich automatisch aus, wenn keine Hintergrund-Shells aktiv sind.
- Das Schließen des letzten Terminal-, Browser- oder Datei-Tabs schließt den Seitenbereich automatisch, und das erneute Öffnen des Terminals startet einen neuen Tab (basierend auf #49 von @moveju112).
- Projektordner und Seitenleistenabschnitte bleiben standardmäßig geöffnet und merken sich ihren eingeklappten Zustand, während das Auswählen einer Sitzung in einem eingeklappten Ordner diesen automatisch öffnet. Sitzungen können zudem per Drag-and-Drop neu angeordnet oder nach letzter Aktivität sortiert werden.
- Die Android-App kann nun im Hintergrund nach Updates suchen, Aktualisierungen herunterladen, Signaturen verifizieren und neue Versionen direkt installieren (mit dem nächsten Update der Android-App).
- Die automatische Reasoning-Steuerung lässt sich nun pro Modellroute in den Routeneinstellungen festlegen und für Automatisierungen mit `+noauto` deaktivieren. Unter Einstellungen > Verbindung können gekoppelten Geräten zudem benutzerdefinierte lokale Spitznamen zugewiesen werden.

### Änderungen

- Kräftigere Akzentfarben und höherer Textkontrast; Überschriften von Tool- und Verlaufskarten nutzen ein dezentes Grau mit reinen Umrandungen; Inline-Code erscheint als graue Chips und Zitate mit einer linken Linie; ausgewählter Text und Diff-Zeilennummern erreichen in beiden Designs ein Kontrastverhältnis von mindestens 4,5:1.
- Das Seitenmenü öffnet sich ohne Schattenwurf und dunkelt den Hintergrund um 40 % ab.
- Der Branch- und Worktree-Chip über dem Eingabefeld erscheint nur in Git-Projekten und ausschließlich vor dem Beginn einer Unterhaltung.
- Die Anzahl geänderter Dateien im Eingabebereich deckt nun die gesamte Sitzung ab, anstatt nach jedem Durchlauf zurückgesetzt zu werden.
- Der Schalter für die Visualisierung wurde aus der Kopfzeile des Panels entfernt; Visualisierungen öffnen sich automatisch oder über ihre Karte in der Unterhaltung.
- Der Kontextring öffnet sich nur noch beim Anklicken und nicht mehr beim Daraufzeigen mit der Maus (#48).
- Auf Smartphones fügt die Eingabetaste einen Zeilenumbruch ein; das Senden erfolgt über die Schaltfläche.
- Nachrichten werden unterhalb des Eingabebereichs sanft ausgeblendet, anstatt abrupt abgeschnitten zu werden.
- Dateien außerhalb des Projekts zeigen ihren Namen mit dem vollständigen Pfad im Tooltip anstelle eines Abzeichens.
- Flüssigeres Scrollen, insbesondere unter Android: Die Unterhaltung wird maximal einmal pro Bildwiederholung neu gezeichnet, die Ladeanzeige animiert auf der GPU, die Scrollposition wird beim Anhalten gespeichert, Toucheingaben werden nicht mehr blockiert und das Ausblenden unter dem Eingabebereich zeichnet nicht mehr die gesamte Liste neu.
- MCP-Tool-Aufrufe erzwingen Ausführungs-Timeouts (standardmäßig 120 Sekunden) ohne hängenzubleiben oder abgebrochene Anfragen zu wiederholen, melden Abstürze von stdio-Prozessen mit Fehlerdetails und unterstützen Paginierung für lange Werkzeuglisten.
- Automatisch leeren wird für inaktive Sitzungen ausgeführt, bevor Hintergrundabschlüsse die Unterhaltung wieder aufwecken.
- Beim Starten der Desktop-App unter macOS werden Homebrew-Verzeichnisse an `PATH` angehängt, ohne bestehende Pfadeinträge zu verwerfen.
- Das mobile Remote-Terminal enthält eine eigene Tastenleiste mit Modifikatoren und Navigationstasten (mit dem nächsten Update der Android-App oder iOS-App).

### Fehlerbehebungen

- Das Antippen eines Links im Chat öffnete bisher einen leeren In-App-Browser; die Seite lädt nun zuverlässig und öffnet sich auf Smartphones im Vollbildmodus (#41).
- Die Nachdenkanzeige blieb bis zum Laden der App-Sprache auf Englisch; der Schimmereffekt auf Smartphones wurde korrigiert.
- Die Verlaufskarte, der Eingabebereich und das Änderungen-Panel konnten voneinander abweichende Anzahlen geänderter Dateien anzeigen.
- Das erste Hochscrollen in langen Unterhaltungen konnte zu Darstellungsprüngen führen.
- Das Schließen des letzten Terminal-Tabs erstellte fälschlicherweise einen neuen Tab und flackerte (#49).
- Das Lesen von Dateien liefert keine veralteten Inhalte mehr zurück und meldet keine Zeilenbereiche, die nicht tatsächlich übermittelt wurden, selbst wenn eine große Datei an derselben Stelle mit identischer Größe überschrieben wird (#54, danke an @22nsuk).
- Das Speichern von Dateien und die Batch-Wiederherstellung behalten die Textkodierung bei, verwerfen verlustbehaftete Speicherungen, schützen geänderte Puffer bei Lesekonflikten und protokollieren Batch-Schreibvorgänge unter Beibehaltung von Dateiberechtigungen und Pfadschreibweise (#39, danke an @22nsuk).
- Unter macOS bewegen `Cmd+Up` und `Cmd+Down` den Cursor innerhalb von Textfeldern, anstatt Tastenkürzel für die Arbeitsbereichsnavigation auszulösen.
- Konfigurations- und Statusdateien, die mit einer Byte-Reihenfolge-Markierung (BOM) beginnen, laden fehlerfrei, anstatt abzustürzen oder neu initialisiert zu werden.
- Bei der Anmeldung bei OpenAI bleibt der vollständige Modellkatalog erhalten, anstatt verfügbare Modelle versehentlich auszublenden.
- Unter Linux führte das Einfügen oder Lesen von Bildern zum Absturz des Mixdog-Hintergrunddienstes und brach den laufenden Durchlauf ab; Bilder werden nun über ein Build der Bildbibliothek verarbeitet, das dort zuverlässig funktioniert (#56, #57, danke an @cronoboris).
- Nach einem unvorhergesehenen Beenden von Mixdog (Herunterfahren von Windows, Installationsprogramme, Beenden über den Task-Manager) konnte jede Aktion mit dem Fehler „daemon session endpoint is unavailable“ fehlschlagen und keine Unterhaltungen anzeigen, bis eine verbliebene Sperrdatei entfernt wurde; veraltete Sperren werden nun automatisch erkannt und behoben. Eine unlesbare Datei im temporären Ordner verhindert den Start des Hintergrunddienstes ebenfalls nicht mehr, und falls der Start dennoch fehlschlägt, zeigen die Fehlerdetails die tatsächliche Ursache und den Speicherort der Protokolle an.

### Sonstiges

- Übersetzungen neuer und geänderter Begriffe wurden in allen 11 Sprachen überarbeitet.
- Rohdaten der Terminal-Bench-Auswertung für DeepSeek V4.1 Flash über 89 Aufgaben im Vergleich von Mixdog mit DSH veröffentlicht (#43) und die vollständige GPT-6.1 Sol-Evaluierungsvorlage hinzugefügt.
- App-Symbole für Mobilgeräte an das Titan-Design der Desktop-Anwendung angepasst (mit dem nächsten Update der Android-App).

## v1.1.2 - 2026-10-12

Der Hinweis „Neuigkeiten“ erscheint nach einem Update jetzt auch dann, wenn der lokale Speicher der App verloren gegangen ist, wartet, bis die Willkommensseite bzw. Tour des Starter-Guides geschlossen wurde, und erscheint nach einem Downgrade nicht mehr erneut.

Der Starter-Guide erscheint für bestehende Nutzer nicht mehr erneut, nachdem der lokale Speicher verloren ging oder die App aktualisiert wurde.

Die Nutzung von Muse Code und MiMo wird in der Seitenleiste jetzt in einer eigenen Zeile angezeigt statt als Grok.

Die Geschwindigkeit Ultrafast wird auf Modellbezeichnungen orange dargestellt, auch in den Agentenzeilen im seitlichen Dock.

In der Composer-Insel öffnet ein Klick auf das Dateisegment die Liste der geänderten Dateien im rechten seitlichen Dock, wenn mehrere Dateien geändert wurden (bei einer einzelnen geänderten Datei wird weiterhin deren Diff geöffnet). Auch die Segmente „Agent“ und „Shell“ öffnen ihre Listen im seitlichen Dock, im Format der Seitenleiste „Agenten“ und per Tastatur bedienbar.

Tool-Zeilen zeigen während der Ausführung keinen Lichtlauf mehr.

Wird im Dialog „MCP-Server hinzufügen“ ein Server hinzugefügt, wird er jetzt tatsächlich angelegt; ein bereits vorhandener Name wird abgelehnt, statt den bestehenden Server zu überschreiben.

Unter Linux prüft „Zulassen“ für den Eingabezugriff von Computer Use jetzt den tatsächlichen Zugriff auf `/dev/uinput`, repariert ihn bei Bedarf und erklärt, was zu tun ist, falls es weiterhin fehlschlägt: abmelden und wieder anmelden, den Benutzer zur Gruppe `input` hinzufügen oder das fehlende uinput-Modul aktivieren (#32).

## v1.1.1 - 2026-10-12

Das Weiterführen einer Sitzung nach dem Wechsel des Modells („In <Modell> weiterführen“) und das erneute Versuchen eines fehlgeschlagenen Durchgangs („Erneut versuchen“) schlagen nicht mehr mit „submit options contains an unsupported field.“ fehl.

Muse Code (Meta) ist als Abo-Anbieter verfügbar: Melden Sie sich im Browser mit einem Gerätecode an und sehen Sie Ihre rollierende und wöchentliche Nutzung direkt in Mixdog.

Die Anmeldung bei MiMo (Xiaomi) ist unter Einstellungen → Entwickleroptionen verfügbar, neben Cursor und Antigravity (standardmäßig deaktiviert).

Die neue Einstellung „Anweisungsdateien“ unter Einstellungen → Allgemein kann AGENTS.md- / CLAUDE.md-Regeln aus Ihren Home-Ordnern (~/.codex und ~/.claude) und dem Projektordner automatisch in neue Sitzungen einbinden. Zur Auswahl stehen AGENTS.md, CLAUDE.md, Alle oder Aus. Standardmäßig ist sie ausgeschaltet; da diese Dateien als Anweisungen vertraut werden, aktivieren Sie sie nur für Repositories, denen Sie vertrauen.

Daybreak Blue ist jetzt ein Schalter pro Route unter „Automatisches Reasoning“ bei den unterstützten Modellen, abhängig von der Modellliste des Anbieters. Das separate Blue-Modell entfällt, und bestehende Routen wechseln zu einem unterstützten Modell mit aktiviertem Blue.

- Der Auto-Reasoning-Bewerter v6 wird nach dem Update automatisch installiert. Es handelt sich um EmbeddingGemma 2, ausschließlich für die Bewertung des Reasoning-Aufwands feinabgestimmt; er bewertet sowohl Anfragen als auch Werkzeugschritte von Agenten. Auf denselben 12,029 zurückgehaltenen Elementen ist er genauer als Jev 1.13 (exakte Stufe 78,5 % vs. 72,7 %; zwei oder mehr Stufen daneben 0,6 % vs. 1,4 %) und entscheidet auf Ihrem PC in etwa 115 ms. Details: `docs/auto-reasoning-effort.md`

Automatisches Reasoning erscheint jetzt überall, wo Modell und Aufwand angezeigt werden, als „Auto“ – etwa in der Agenten-Seitenleiste, in Workflows, Zeitplänen und Webhooks. Die Arbeitsstatuszeile zeigt den Aufwand, den Auto tatsächlich gewählt hat, in Ihrer Sprache (z. B. „Denkt nach (medium)“).

Die Composer-Insel über dem Nachrichtenfeld wurde überarbeitet. Ziele zeigen ein Statussymbol, Fortschrittspunkte pro Aufgabe und „In Bearbeitung“; Agenten, Shells und geänderte Dateien werden getrennt mit eigenen Symbolen gezählt; und Agenten, die auf Ihre Genehmigung warten, zeigen „Warten auf Genehmigung“ und eine „Wartet auf Sie“-Anzahl, statt beschäftigt zu wirken. Ein Klick auf einen Agenten öffnet seine Sitzung, die Laufzeit eines Agenten zählt jetzt ab dem aktuellen Durchgang statt ab der Erstellung, und die Insel bleibt nach Abschluss kurz sichtbar, statt zu flackern. Auch im Agenten-Bereich werden Agenten markiert, die auf Genehmigung warten.

Ihre eigenen Nachrichten zeigen nicht mehr „von <diesem PC>“; die Geräteangabe erscheint nur bei Nachrichten von anderen Geräten.

Das Nutzungsfenster öffnet sich sofort mit den zuletzt bekannten Werten, während die aktuellen Zahlen im Hintergrund aktualisiert werden.

Das automatische Update unter macOS funktioniert jetzt. In früheren Versionen fehlte der macOS-Update-Feed, sodass sich Mac-Installationen nicht selbst aktualisieren konnten.

Der Hinweis „Neuigkeiten“ nach einem Update geht nicht mehr verloren, wenn er nicht angezeigt werden konnte; er gilt erst als gesehen, wenn er tatsächlich angezeigt wurde.

Die Seite mit den Verbindungseinstellungen springt beim Öffnen nicht mehr, und die Schaltfläche „Verwenden“ für Reset-Guthaben ist auf dem Smartphone kompakter.

Tool-Pfade wie /C:/… werden jetzt akzeptiert, edit akzeptiert old_str / new_str als Aliase, mehrere in einer Zeichenfolge verbundene Pfade werden verstanden (innerhalb des Projekts), und Fehlermeldungen sind klarer.

Lang laufende Shell-Befehle im Hintergrund, etwa Dev-Server, blockieren neue Shell-Befehle nicht mehr.

Temporäre Dateien werden sicherer aufgeräumt, und neue Aufgaben werden nicht mehr als fehlgeschlagen gemeldet, wenn nur das Speichern des automatischen Titels scheitert.

Mixdog Desktop läuft jetzt unter Linux als AppImage oder .deb-Paket, für x86_64 und arm64 (glibc 2.31 oder neuer; Ubuntu 20.04, Debian 11 und später), und aktualisiert sich automatisch. Unter GNOME mit Wayland erstellt Computer Use Screenshots über die mitgelieferte Mixdog-GNOME-Shell-Erweiterung, zeigt seine „In Benutzung“-Anzeige in der Shell, ohne dem gesteuerten Fenster den Fokus zu nehmen, und lässt sich mit Ctrl+Alt+Esc stoppen; nach der erstmaligen Installation der Erweiterung einmal ab- und wieder anmelden.

Mixdog für Android 0.1.12 bringt eine neue Kopplung: Öffnen Sie auf Ihrem PC Einstellungen > Verbindung > Smartphone, scannen Sie den QR-Code, um die App zu installieren, geben Sie dann den dort angezeigten 6-stelligen Code in der App ein und erlauben Sie ihn auf Ihrem PC. Außerdem ist behoben, dass das Nachrichtenfeld unter Android 15 von der Tastatur verdeckt wurde.

## v1.1.0 - 2026-10-11

- Eine neue Option „Smartphone“ unter Einstellungen > Verbindung zeigt einen QR-Code zur Installation der Mixdog-Mobil-App (verfügbar für iPhone über die TestFlight-Beta und für Android als APK). Nach der Installation wird die Kopplung durch Eingabe eines 6-stelligen Codes in der App und Bestätigung auf dem Desktop-PC abgeschlossen.

- Die Web-App kann jetzt Push-Benachrichtigungen von allen gekoppelten PCs empfangen, sodass Sie über abgeschlossene Aufgaben und Modellantworten auf allen Computern auf dem Laufenden bleiben.

- Markdown-Dateien bieten jetzt die Ansichten Vorschau, Rich-Text und Quelltext sowie eine Gliederung und eine parallele Vorschau. Der Rich-Text-Editor speichert Änderungen direkt in der Datei, während Frontmatter, Zeilenumbrüche und unberührte Formatierungen erhalten bleiben – inklusive Konflikterkennung und Backups zurückgehaltener Bearbeitungen bei externen Dateiänderungen.

- Registrierte Projekte in der Sitzungs-Seitenleiste sind jetzt als Ordner über den letzten Sitzungen organisiert und zeigen ihre neuesten Unterhaltungen sowie eine Schaltfläche zum Starten einer neuen Aufgabe in diesem Projekt. Kategorien und Ordner lassen sich per Drag-and-Drop neu anordnen, und Kontextmenüs per Rechtsklick ermöglichen das Öffnen, Umbenennen, Favorisieren, Archivieren, Löschen oder Vererben von Sitzungen.

- Die Desktop-App unterstützt wieder Intel-basierte Macs (macOS x64) ohne ONNX-Abhängigkeiten. Die lexikalische Erinnerungssuche bleibt erhalten, während die lokale semantische Suche und automatisches Reasoning auf Intel-Geräten entfallen.

- Beim Speichern unter wird die bestehende Zieldatei nicht mehr überschrieben oder gelöscht, wenn der Download fehlschlägt. Das Entfernen eines gekoppelten Geräts unter Einstellungen > Verbindung wird bei einer Wiederverbindung automatisch wiederholt, falls das Relay vorübergehend nicht erreichbar war.

- Das Lesen und Bearbeiten von Dateien bindet die Cache-Wiederverwendung und Bereichsindizes an verifizierte exakte Dateiversionen. Beim Löschen oder Patchen großer Dateien über 8 MiB in apply_patch wird der Speicherverbrauch begrenzt, anstatt ganze Dateien einzulesen, und lokale HTML-Vorschau-Berechtigungen bleiben streng auf ihre Ursprungssitzung beschränkt.

- Konfigurationsstandardwerte verbleiben im Code statt in Dateien auf der Festplatte: Konfigurationsdateien speichern nur Ihre benutzerdefinierten Änderungen, sodass unveränderte Einstellungen bei Updates nahtlos neue Standardwerte übernehmen.

- Die Ressourcennutzung im Leerlauf wurde bei Hintergrunddiensten deutlich reduziert, mit weniger Daemon-Prüfungen, entprellter Dateiüberwachung bei der Suche und zwischengespeicherten Tageszusammenfassungen für Nutzungsstatistiken.

- Shift+Enter fügt im Nachrichteneingabefeld auch nach Zeichen mit Umschalttaste zuverlässig einen Zeilenumbruch ein, und das Drücken der Eingabetaste sendet während der koreanischen IME-Texteingabe nicht mehr vorzeitig ab.

- Die Übersetzungsqualität wurde für alle 11 unterstützten Sprachen überprüft und verbessert, wobei Oberflächenbeschriftungen korrigiert und lokalisierte Dialoge aktualisiert wurden.

## v1.0.12 - 2026-10-10

- Das Änderungsprotokoll unter Einstellungen > Über listet die Hinweise der installierten Version auf; in v1.0.11 endete es noch bei v1.0.10, sowohl in der Desktop-App als auch auf der Remote-Webseite.

- Das Änderungsprotokoll ist in jeder App-Sprache verfügbar, und nach einem Update zeigt die App einmalig, was in dieser Version neu ist.

- Automatisches Reasoning ist bei unterstützten Modellen standardmäßig aktiviert: Jede Nachricht und jeder Tool-Schritt erhält den Reasoning-Aufwand, den er braucht. Sein Modell wird bei der ersten Nutzung im Hintergrund heruntergeladen statt beim Start, und die Karte Integriert zeigt das Modell und seine Grundlage.

- Dateilinks in einer Unterhaltung öffnen sich daneben im Seitenbereich als Tabs. Ein neuer Link ersetzt den Vorschau-Tab, sodass sich keine Tabs mehr ansammeln; ein Tab bleibt erhalten, sobald Sie ihn doppelt anklicken, Geöffnet lassen wählen oder die Datei bearbeiten. Höchstens acht Datei-Tabs bleiben geöffnet. Einstellungen > Allgemein > Link-Vorschau schaltet dies ab.

- CSV- und TSV-Dateien öffnen sich als bearbeitbare Tabelle: Zellen kopieren und einfügen, Zeilen und Spalten hinzufügen oder entfernen, mit Ctrl+S speichern und mit Ctrl+Z und Ctrl+Y rückgängig machen oder wiederholen.

- PDF- und Office-Dateien (Word, PowerPoint, Excel) werden im Seitenbereich in der Vorschau angezeigt. Office-Seiten öffnen sich sofort erneut, und ein Link beginnt mit der Konvertierung seines Dokuments, sobald Sie mit der Maus darauf zeigen.

- Unterhaltungen lassen sich mit einem Stern markieren: Favoriten bleiben oben in der Sitzungsliste, und der Stern erscheint, wenn Sie mit der Maus über eine Zeile fahren.

- Die Suche findet Text in früheren Unterhaltungen. Eine gelöschte Unterhaltung hinterlässt keine Suchergebnisse, egal auf welchem Weg sie entfernt wurde.

- Wenn Sie nach oben scrollen, während eine Antwort gestreamt wird, bleibt Ihre Position erhalten, statt wieder nach unten zu springen.

- GitHub-Aktionen in einer Antwort werden in einer GitHub-Karte zusammengefasst, und die Schleife der Denkanzeige springt beim Neustart nicht mehr.

- Anbieterkonten zeigen ihre Anmelde-E-Mail, und beim erneuten Verbinden desselben Kontos bleiben Name und Nutzungsverlauf erhalten, statt einen neuen Eintrag anzulegen. Der Nutzungsdialog listet keine getrennten Konten mehr auf.

- Ein aus der Warteschlange zurück in den Entwurf geholter Prompt erscheint nach einem Neustart nicht mehr erneut, und beim schnellen Wiederöffnen der App bleibt die Unterhaltung bearbeitbar, statt schreibgeschützt geöffnet zu werden.

- Übersetzungskorrekturen: Falsche Beschriftungen wie Git im Italienischen, Models im Vietnamesischen und Effort im Chinesischen und Japanischen werden jetzt richtig angezeigt.

- In der Smartphone-Weboberfläche fügt Enter einen Zeilenumbruch ein, und die Senden-Schaltfläche sendet.

- Memory startet auf Windows-Profilen, deren Benutzerordnername nicht reines ASCII ist.

- Sicherheitsupdates für die Abhängigkeiten image-size und js-yaml (CVE-2025-71329, CVE-2026-84375).

## v1.0.11 - 2026-10-08

- Der integrierte Browser zeigt Seiten auf Windows-Displays mit einer Skalierung über 100 % wieder an, statt mit „Browser display did not recover after the page changed“ zu scheitern (#8). Seiten folgen außerdem Änderungen der Anzeigeskalierung, auch Tabs, die zu diesem Zeitpunkt nicht sichtbar waren.

- Word-, PowerPoint- und Excel-Dateien (.docx, .pptx, .xlsx, .xlsm) können an Nachrichten und Automatisierungen angehängt werden, und ihr Text erreicht jedes Modell. Dateitypen, die sich nicht anhängen lassen, weisen jetzt darauf hin und fügen stattdessen den Dateipfad ein; leere Dateien oder Dateien, die keine echten PDFs sind, werden mit einer klaren Meldung abgelehnt.

- PDFs und Bilder aus früheren Teilen einer Unterhaltung werden auch nach einem Neustart der App weiterhin an das Modell gesendet. Modelle ohne native PDF-Unterstützung erhalten den Text des PDFs. Beim Lesen eines PDFs mit mehr als 100 Seiten werden die ersten Seiten als Text zurückgegeben, und passwortgeschützte oder ungültige PDFs liefern einen klaren Fehler, statt spätere Anfragen zu beeinträchtigen.

- Bilder und Dateien, die MCP-Tools zurückgeben, erreichen das Modell als Bilder und Dateien statt als roher kodierter Text; nicht unterstützte oder zu große Medien werden beschrieben.

- Zusammenfassungen, die beim Komprimieren einer langen Unterhaltung entstehen, enthalten jetzt auch lange Nachrichten und vermerken angehängte Bilder und Dateien.

- Lokale Nur-Text-Modelle behalten den Text angehängter Dokumente, und frühere Bilder werden zu einem kurzen Hinweis, statt die Unterhaltung zu stoppen.

- Feedback, optional mit Screenshots, kann unter Einstellungen > Über gesendet werden, und dort lässt sich auch das Änderungsprotokoll lesen.

- Aktuelle Unterhaltungsnachrichten lassen sich unmittelbar nach dem Speichern in der Erinnerungssuche nach Bedeutung finden.

- Suchergebnisse werden nur wiederverwendet, solange sie noch aktuell sind (#7), und eine Dateilistensuche nach einer Inhaltssuche liefert Dateinamen statt des früheren Inhalts (#9).

## v1.0.10 - 2026-10-08

- Benutzerdefinierte API-Anbieter können in den Einstellungen mit anbieterspezifischen Verbindungsadaptern registriert werden.

- QR-Codes für Remote-Verbindungen erscheinen erst, wenn das Relay bereit ist, und veraltete Kopplungskarten werden entfernt.

- Fortlaufende OpenRouter-Modellaliasse können für Main und Agenten ausgewählt und gespeichert werden. Aktuelle Aliasse und stabile Modelle werden nicht mehr fälschlicherweise wegen des Katalogalters, neuerer Vorschauversionen oder der Familienlimits der Modellauswahl ausgeblendet.

- Die native Patch-Initialisierung hält ihren Prozess am Leben, solange die Verifizierung aussteht, und verhindert so ein vorzeitiges Beenden, wenn sich Vorwärmen und Verifizierung überschneiden.

## v1.0.9 - 2026-10-07

- Allgemeine und Projektanweisungen erreichen jede neue Unterhaltung auch dann, wenn die Erweiterung „Erinnerungen“ nicht installiert oder ausgeschaltet ist; dieser Schalter betrifft jetzt nur noch die Erinnerungs- und Recall-Tools. Das Speichern einer Anweisung wartet nicht mehr mehrere Sekunden auf das Embedding-Modell, Anweisungen werden wie geschrieben und ohne interne IDs übernommen, und sie dürfen insgesamt bis zu 32 KB umfassen.

- Die Anmeldung bei GitHub über die Einstellungen und jede andere Funktion, die einen Terminalprozess startet, funktionieren in der installierten Desktop-App wieder, statt mit „posix_spawnp failed“ zu scheitern. Ein veraltetes zusätzliches GitHub-Konto, das von gh gespeichert wurde, führt bei einer erfolgreichen Anmeldung nicht mehr zur Meldung „no account is signed in“.

- Browser Use und Computer Use fragen vor ihrem ersten Aufruf in einer Sitzung nicht mehr nach einer Genehmigung, und `setup set_first_use_approval` entfällt.

- Die Tool-Genehmigungskarte entspricht den Karten oberhalb der Eingabe: Warnsymbol, Titel und Tool stehen in einer Zeile, der Grund steht darunter und nennt nur den zu genehmigenden Befehl, Pfad oder die URL (keine Ordnerzeile und keine Argumentenliste), und „Ablehnen“ steht dezent neben „Zulassen“.

- Neue Modelle übernehmen ihre Fähigkeiten aus den Anbieterkatalogen, statt auf einen Release zu warten: Änderungen des Aufwands mitten in der Unterhaltung über die ChatGPT-Route, Fast mode und Cache-Einstellungen über die OpenAI-API-Route, Fast mode bei Claude und Reasoning-Aufwand bei xAI. GPT-6.1 Sol und Claude Sonnet 5.5 werden jetzt unterstützt, und der Fast-Schalter erscheint nicht mehr bei Claude-Modellen, die ihn nicht nutzen können.

- Claude Sonnet 5.5 zeigt seine Notizen zwischen Tool-Aufrufen wieder an, und Claude-Fable- und Mythos-Modelle können die gehostete Websuche nutzen.

- Die vom jeweiligen Anbieter erwartete Client-Version wird zwischen den Starts gespeichert, sodass ein Neustart oder ein Offline-Start nicht mehr auf einen alten eingebauten Wert zurückfällt.

- Weitere „Unterhaltung zu lang“-Fehler von GLM, Kimi, Qwen, MiniMax, xAI und anderen Backends lösen jetzt eine Komprimierung aus, statt den Durchlauf zu beenden, und eine Claude-Überlastung mitten in einer Antwort folgt denselben Wiederholungs- und Fallback-Regeln wie eine zu Beginn einer Antwort.

- Hinweise und Fehler stapeln sich nicht mehr über der Eingabe: Bestätigungen von Slash-Befehlen sowie Fehler bei Mikrofon, Anhängen und Befehlen erscheinen als Benachrichtigungen, und der Fortschritt von Sprach-Downloads wird nur auf der zugehörigen Einstellungskarte angezeigt. Jeder Fehler wird jetzt einheitlich ohne umrandete Karte dargestellt, und Downloads lokaler Modelle zeigen unter ihrer Zeile einen Fortschrittsbalken in voller Breite.

## v1.0.8 - 2026-10-05

- Die macOS-App ist mit einem Developer-ID-Zertifikat signiert und von Apple notarisiert, sodass eine heruntergeladene Kopie ohne Gatekeeper-Warnung geöffnet wird und die macOS-Autoaktualisierung neue Versionen installieren kann. Die Abfragen für Mikrofon und AppleScript erklären jetzt, wofür Mixdog sie verwendet.

## v1.0.7 - 2026-10-04

- Browser Use auf dem Smartphone streamt die Desktop-Seite live, statt Schnappschüsse zu aktualisieren, und akzeptiert dieselben Maus-, Touch-, Rad-, Tastatur- und IME-Eingaben wie der Desktop-Bereich. Wenn ein Agent die Seite übergibt (zum Beispiel bei einem CAPTCHA), öffnet sie sich auch auf dem Smartphone.

- Die Tool-Aktivität im Transkript ist leichter zu überblicken: Jede Zeile beginnt mit einem kurzen Verb, Lese- und Suchvorgänge zeigen Ergebnisse pro Datei, Auflistungen zeigen Dateizeilen, Befehle stehen in einem eigenen Feld, die Ausgabe von `git diff` wird als Diff dargestellt, und für eine vom Browser besuchte Seite gibt es eine Karte, die sie im Bereich wieder öffnet.

- Benachrichtigungen über abgeschlossene Durchläufe kommen früher an, zeigen einfachen Text statt rohem Markdown, enden mit einem vollständigen Satz und werden nicht mehr durch lang laufende Shell-Hintergrundjobs zurückgehalten.

- Zuletzt verwendete Sitzungen öffnen sich nach einem Neustart und bei erneutem Aufruf schneller.

- Das Setup-Tool kann OAuth-Konten, Entwickleroptionen, Anheftungen der Aktivitätsleiste und den MCP-Server eines Plugins verwalten, und Anfragen aus Sitzungen in geteilten Bereichen werden verarbeitet. Das eigene Auto-Clear-Zeitfenster eines Anbieters hat jetzt Vorrang vor dem globalen.

- Das Git-Tool wird überall aktiviert, wo `git` installiert ist, ohne dass eine Erweiterung installiert werden muss. Zeitpläne und Webhooks stellen immer an die App-Sitzung zu.

- Die App-Oberfläche bleibt bei 100 % Skalierung, in einem anderen Fenster oder Terminal gespeicherte Einstellungen gelten sofort, und Rahmen, Symbole, Listenabstände und Dialogeinblendungen sind einheitlicher.

## v1.0.6 - 2026-10-03

- Push-Benachrichtigungen auf dem Smartphone bleiben stumm, solange die App auf dem Bildschirm ist, folgen einem Abonnement, das der Browser selbstständig erneuert, und der Schalter wird ausgeschaltet, wenn Benachrichtigungen in den Systemeinstellungen blockiert sind.

- Die Smartphone-App bleibt nach einem Relay-Update nicht mehr auf dem Ladebildschirm hängen, wenn sie zurückkehrt; sie lädt fertig, sobald sich der Desktop wieder verbindet, und ein schneller erster Start überspringt die Installation des Service Workers der App nicht mehr.

- Unter Android schließt die Zurück-Geste das geöffnete Panel oder Menü, ohne dass die Navigationsleiste aufblitzt.

- Workspace-Tabs, die Kopfzeile des Seitenpanels und die Studio-Bereinigungsschaltfläche sind kompakter, und der ausgewählte Tab hebt sich deutlicher ab.

- Nutzungsbeschriftungen sind kürzer, das zurückzusetzende Kontingent wird stundenweise angegeben, sobald weniger als ein Tag übrig ist, und übersteigt nie den Rest; zudem wurden Übersetzungen in allen Sprachen überarbeitet.

## v1.0.5 - 2026-10-03

- Die Desktop-App kann eine Betriebssystem-Benachrichtigung mit Ton auslösen, wenn ein Durchlauf mit seiner endgültigen Antwort endet, und die Benachrichtigung führt zurück zu dieser Sitzung.

- Die Office-Tools erstellen docx-, xlsx- und pdf-Dokumente aus HTML über eine gemeinsame Browsersitzung.

- Die Nutzung zeigt Schätzungen des Kontingentwerts und Summen pro Sitzung.

- Die Hosts für Browser und Computer Use sind robuster: Frame-Transformationen, visueller Datenschutz, gekachelte Screenshots und Wiederherstellung nach Fehlern.

- Die PowerShell-Syntaxprüfung hält Fragmente aus Verb und Bindestrich in Pfaden nicht mehr für Cmdlets.

- `adm-zip` wird wegen CVE-2026-102282 auf 0.6.1 aktualisiert.

## v1.0.4 - 2026-10-01

- Modellauswahlen werden aktualisiert, sobald sich ein Anbieter ändert. Browserbasierte OAuth-Anmeldungen (OpenAI, Grok, Cursor, Antigravity) und Kontowechsel laden die Auswahl jetzt sofort statt erst nach einem Neustart neu, und ein in einem Fenster verbundener, entfernter oder gewechselter Anbieter aktualisiert auch jedes andere Desktop-Fenster und jedes gekoppelte Smartphone.

- Das Schließen des Fensters fragt nicht mehr nach. Die Einstellungen bieten unter „Beim Schließen des Fensters“ die Wahl zwischen „Im Infobereich ausblenden“ (Standard) und vollständigem Beenden, das Tray-Symbol ist ab dem Start verfügbar, und die Beenden-Bestätigung in der App entfällt.

- Zeilen von Workflow-Agenten sehen überall gleich aus: Eine Zeile ohne festgelegtes Modell, auch Websuche, zeigt „Standard“, und Agentennamen und Modellbezeichnungen bleiben unübersetzt. Nicht ausgewählte Workspace-Tabs liegen auf einer blassen Fläche statt zwischen dünnen Trennlinien.

- Das Goal-Tool und der Skill goal-management beschreiben Ziele als Aufgabenliste für genehmigte Arbeit über mehrere Durchläufe hinweg und schließen wiederkehrende Zeitpläne sowie Vorhaben aus, die wochenlang auf externe Ereignisse warten.

## v1.0.3 - 2026-10-01

- Die Mediengenerierung erfasst pro Bild- oder Videoauftrag eine Nutzungszeile mit den vom Anbieter gemeldeten Tokens, Bildern, Sekunden und Kosten, sodass Medien von Gemini, Antigravity, Codex und xAI neben Textmodellen in den Nutzungs- und Kostensummen erscheinen. Die Medienpreise stammen aus dem veröffentlichten Preiskatalog.

- Stopp und Fortsetzen bei Computer Use erholen sich sauber nach einer fehlgeschlagenen Bereinigung: Inaktive Worker werden stillgelegt, statt in ein Timeout zu laufen, und ein Stopp oder Fortsetzen durch den Nutzer löscht den veralteten Zustand „input not confirmed released“.

- Sitzungen, die auf Shell-Hintergrundjobs warten, werden als wartend statt als inaktiv angezeigt, und die Anzeige der Shell-Jobs zeigt nicht mehr die Jobs eines früheren Besitzers und verliert keine Aktualisierungen, die während einer Abfrage eintreffen. Sitzungs- und Agentenlisten überspringen überflüssige Neuzeichnungen, wenn sich nichts geändert hat. Das Nutzungsdiagramm, die Rail-Seiten, Workspace-Tabs, Erweiterungslisten und Dialoge haben ein überarbeitetes Erscheinungsbild.

- Identische gleichzeitige grep- und read-Scans teilen sich einen nativen Scan, zwischengespeicherte Ergebnisse werden nach Änderungen pro Pfad ungültig gemacht, und ein abgebrochener Patch hört auf, bevor weitere Dateien geschrieben werden. Die Code-Graph-Suche erkennt Windows-Pfade unabhängig von Groß-/Kleinschreibung, Trennzeichen sowie Verbatim-Präfixen (`\\?\`) und UNC-Präfixen. Ein fehlschlagender Pre-Tool-Hook blockiert das Tool jetzt, statt es laufen zu lassen.

- Der Browser-Skill lässt Seiten im Hintergrund, es sei denn, die Seite selbst ist das Ergebnis oder der Nutzer muss darauf handeln. Die Desktop-Entwicklung (`npm run dev`) und die direkten Windows-E2E-Skripte laufen in einem frischen, isolierten Profil auf dem CDP-Port `9342`.

## v1.0.2 - 2026-10-01

- Kopierschaltflächen im Transkript können aus dem vertrauenswürdigen Desktop-Fenster in die Zwischenablage schreiben. Antworttext, Codeblöcke, Tool-Ausgaben und Diffs pro Datei haben Regressionsabdeckung für exakt kopierten Text, Wiederholungen und sich ändernde Inhalte; Lesezugriffe auf die Zwischenablage und Berechtigungen für andere Fenster bleiben blockiert.

- Die Befehle für Modell und Aufwand öffnen die Modellauswahl der aktuellen Unterhaltung, und deaktivierte Agenten behalten das für sie ausgewählte Modell. Das Einführungs-Tutorial erklärt die Modellempfehlung für den Maintainer, und die Diagnose deckt jetzt lokale Anbieter, eingebaute Funktionen, Sprache sowie fehlende oder ungültige Plugins ab.

- Windows-Dateilinks verarbeiten kodierte Trennzeichen und Pfade mit Leerzeichen oder koreanischem Text. Eine Dateierwähnung, deren erste Suche fehlgeschlagen ist, kann angeklickt werden, um es erneut zu versuchen. „Alle auswählen“ in Studio umfasst alle Elemente des Tabs, nicht nur die bereits geladenen Seiten.

- Computer Use hält Aufnahmereferenzen im Einklang mit erneuten Lesevorgängen der Barrierefreiheit, bindet neu aufgebaute Steuerelemente nur dann sicher neu, wenn ihre beobachtete Identität übereinstimmt, und wartet, solange der Eingabe-Desktop gesperrt ist, statt die Sperre als Beobachterfehler zu werten.

- Workspace-Tabs und das Einführungs-Tutorial haben ein klareres Erscheinungsbild, die Sitzungsseitenleiste ist beim Start geöffnet, und Tool-Gruppen zeigen das gesammelte Fehlerabzeichen nicht mehr an. Der Text der Projektanweisungen wird nicht mehr in den Umgebungsblock des System-Prompts aufgenommen. Veröffentlichte Pakete schließen verschachtelte Entwicklungstests aus.

## v1.0.1 - 2026-09-30

- Die Desktop-App unter Windows 11 sitzt jetzt in einem Mica-Fensterrahmen mit einer ruhigeren, monochromen Oberfläche: Popups und Panels trennen sich durch Schatten statt durch Rahmen, Auswahlen werden nicht mehr blau, und die Akzentfarbe ist dem Live-Zustand vorbehalten. Der Text folgt einer einheitlichen Schriftskala (12px-Beschriftungen bis zu 20px-Seitentiteln und Kennzahlen), der ausgewählte Tab ist eine erhabene Karte, destruktive Schaltflächen bleiben neutral, bis man sie überfährt, und die Nutzungs- und Kontextdiagramme teilen sich eine Palette.

- Beim Schließen des Fensters wird einmal gefragt, ob Mixdog im Infobereich weiterlaufen oder vollständig beendet werden soll, und die Antwort wird gespeichert. Beim Beenden, während ein Agent noch arbeitet, wird jedes Mal gefragt.

- Die Abonnementnutzung zeigt den Anteil jedes Modells als gestapelte Fläche unter der Gesamtlinie, und ihre Hover-Karte folgt dem Zeiger nur innerhalb des Diagramms.

- Die Unterhaltung bleibt an ihrer neuesten Nachricht haften, wenn eine Karte während des Scrollens ihre Höhe ändert. SVG-Dateien, die ein Agent schreibt, erscheinen als Bildergebnisse und öffnen sich im System-Viewer, und Agenten übergeben visuelle Arbeit wie SVGs oder HTML-Seiten als gespeicherte Dateien, statt ihren Quelltext einzufügen.

## v1.0.0 - 2026-09-30

- Erinnerungen können nicht mehr durch einen Neuaufbau der Runtime lahmgelegt werden. Eine neu aufgebaute Memory-Runtime wird unter einem neuen Release-Tag veröffentlicht, statt Dateien zu ersetzen, die installierte Apps prüfen; eine neue Runtime wird neben der verwendeten installiert, statt sie zu löschen, während PostgreSQL noch daraus läuft, und zwei gleichzeitig installierende Prozesse löschen nicht mehr gegenseitig ihren Download. Lokale Entwicklungs-Deploys verweigern die Ausführung von einem Branch, der hinter seinem Upstream liegt.

- Tool-Karten markieren abgeschlossene Aufrufe nicht mehr als fehlgeschlagen. Ein Befehl, dessen Ausgabe eine `status:`-Zeile enthält, ein `git diff --quiet` oder `git grep`, das einen Unterschied oder keinen Treffer meldet, eine code_graph-Abfrage ohne gefundenes Symbol und das Blättern in gespeicherten tidy-Ergebnissen gelten jetzt als abgeschlossen; ein Git-Befehl mit Exit-Code ungleich null wird wie bei der Shell als Exit angezeigt, und ein Browser- oder Computer-Befehl, der gestoppt wurde, weil der Nutzer die Kontrolle übernommen hat, wird als abgebrochen angezeigt.

- Weniger Tool-Aufrufe scheitern an einem Argumentfehler im ersten Versuch: Das Git-Tool ergänzt ein fehlendes führendes `git`, read gibt sein Limit von 10 Zielen in seinem Schema an, und ein Goal voller erledigter Aufgaben sagt, wie sich Platz für neue schaffen lässt. Fehlerprotokolle erfassen jetzt die Leseziele und die volle Größe von Pfadstapeln.

- Anfragen werden mit der Preisstufe abgerechnet, mit der sie tatsächlich gesendet wurden: Fast- und Priority-Anfragen verwenden ihre veröffentlichten Preise, eine als Standard wiederholte Fast-Anfrage wird als Standard abgerechnet, und Cursor-Fast-Varianten werden als ihr Katalogmodell abgerechnet. Das Umschalten von Fast aktualisiert die Statuszeile sofort.

- Regeln zur Excel-Datenüberprüfung werden geprüft, bevor eine Arbeitsmappe erstellt wird, sodass ein unbekannter Regeltyp oder eine fehlende Grenze auf beiden Backends sofort fehlschlägt. Der Glanzeffekt der Live-Aktivität ist ein kürzeres, blasseres Band, und Namen in Tool-Zusammenfassungen verwenden die mittlere Schriftstärke.

## v0.9.175 - 2026-09-29

- Claude-Agenten behalten ihren Konversations-Cache jetzt 5 Minuten statt einer Stunde. Kommt die nächste Anfrage eines Agenten, nachdem dieser Cache abgelaufen ist – nach einem langen Build oder Test oder wenn ein fertiger Agent wieder aufgegriffen wird –, komprimiert er zuerst seine Unterhaltung, sodass die Anfrage die komprimierte Unterhaltung neu schreibt statt alles, was der Agent angesammelt hatte. In einer Wiederholung der jüngsten Claude-Agentennutzung senkte das die Token-Kosten der Agenten um etwa ein Viertel. Lead-Sitzungen bleiben unverändert.

- Viele parallel laufende Sitzungen bremsen sich nicht mehr gegenseitig aus. Ausstehende Nachrichten werden pro Sitzung geführt, Sitzungszusammenfassungen und Gateway-Nutzung werden angehängt statt neu geschrieben, gespeicherte Transkripte werden außerhalb der Hauptschleife geparst, und ein fehlschlagender Memory-Zyklus zieht sich zurück, statt in einer engen Schleife zu wiederholen. Beim Beenden des Daemons wird der Grund festgehalten. Der separate Multi-Prozess-Sitzungshost entfällt; Sitzungen laufen im Daemon selbst.

- Die vor einem Kontowechsel erfasste Abonnementnutzung wird dem Konto zugerechnet, das bei Beginn der Erfassung verwendet wurde. Grok, Claude und Cursor melden ihre aktuellen Client-Versionen statt fester.

- Die Desktop-App zeigt keine leere Sitzung mehr an, wenn der Daemon ihren Inhalt kurz nach der Antwort auf die Öffnungsanfrage liefert. Das Boot-Skript der gepackten App wird von der Content Security Policy zugelassen, und Projektwurzelprüfungen, Relay-Dispatch-Fehler und die Wiederherstellung von Browsersitzungen wurden korrigiert.

- Ohne Office bearbeitete Arbeitsmappen und Dokumente: Das Leeren einer leeren Zelle löscht nicht mehr die darauffolgende Zelle, das Löschen eines Kommentars findet Kommentare mit Autorenformatierung, über absolute Pfade verknüpfte Teile werden aufgelöst, und Text, der wie ein Ersetzungsmuster aussieht, wird wörtlich eingefügt.

- Heruntergeladene Runtimes (PostgreSQL, pgvector, Schriftarten, FFmpeg) werden vor der Verwendung anhand festgelegter Prüfsummen geprüft. Native Tools beheben einen Fehler beim Parsen von Fenster-IDs, der ein Multibyte-Zeichen teilen konnte, eine Zeitberechnung, die überlaufen konnte, und einen Snapshot-Austausch, der eine unvollständige Datei hinterlassen konnte.

## v0.9.174 - 2026-09-29

- Der Nutzungsdialog beantwortet jetzt eine zweite Frage: wie das Kontingent eines Abonnements aufgebraucht wurde. Neben der Token-Nutzung verfolgt ein Tab „Subscription usage“ die eigenen Limitfenster jedes Anbieters – Codex, Claude, Grok, Cursor, Antigravity und OpenCode Go – beim Ansteigen und Zurücksetzen, mit den Modellen, die den Zähler bewegt haben, und dem Verlauf früherer Fenster. Mixdog zeichnet jede gemessene Kontingentablesung auf; ein Anstieg ohne zugehörige Mixdog-Anfrage wird als Nutzung außerhalb von Mixdog angezeigt, etwa über die Web-App des Anbieters. Ein Anbieterzähler im Nutzungs-Flyout öffnet direkt das zugehörige Abonnement.

- `/doctor` funktioniert auch in der Desktop-App als Dialog (auch unter Einstellungen → System → Doctor). Er führt dieselben schreibgeschützten Gesundheitsprüfungen wie die TUI aus, alle auf einmal und mit einer Frist pro Prüfung, damit eine hängende Prüfung die anderen nicht verdeckt, und jede Warnung oder jeder Fehler sagt, wie er zu beheben ist.

- Neue PowerPoint-Präsentationen werden in HTML gestaltet. Das Modell legt jede Folie in HTML und CSS an, ein lokales Chrome oder Edge rendert sie, und `author` wandelt das vom Browser Gezeichnete in native, bearbeitbare PowerPoint-Objekte um: Textfelder, die die Zeilenumbrüche des Browsers beibehalten, Formen, Linien, Tabellen, Diagramme und Bilder. Koreanischer Text bricht dort um, wo ein Leser es erwartet, eine Geometrieprüfung weist Folien zurück, deren deklarierte Ausrichtungen der Browser nicht bestätigen kann, und `render` zeigt jede HTML-Seite neben ihrem PowerPoint-Rendering. Der Skript-Weg bleibt für Präsentationen, die die gemessenen Elemente des Kits wollen, oder wenn kein lokaler Browser vorhanden ist.

- Das Einfügen oder Löschen von Zeilen und Spalten in einer Arbeitsmappe ohne Excel schreibt jetzt alles um, was diese Zellen benennt, wie Excel es tut: Formeln auf allen Blättern, definierte Namen und Druckbereiche, bedingte Formate, Validierungen, Diagrammreihen, Pivot-Quellen, Filter, Verknüpfungen, Zellverbunde, Tabellen und Zeichnungen. Bisher verschoben sich die Zellen, während ihre Verweise blieben, sodass eine Berichtssumme weiter den alten Bereich addierte und 72.200 anzeigte, wo Excel 74.700 anzeigte. Eine Bearbeitung, deren Verweise sich nicht umschreiben lassen, wird mit der Liste abgelehnt, bevor sich etwas ändert.

- PDFs und zusammengesetzte Tabellenbänder halten koreanische Datumsangaben, Uhrzeiten, Brüche und Beträge in einer Zeile. „10월 14일“, „14시 30분“, „3분의 1“, „12만 6천 원“ und „24억 원“ brechen nicht mehr mitten im Ausdruck um, was ein Entscheidungsdatum oder eine Einsparung auf zwei Zeilen verteilt hatte.

- Office-Dateien sehen gleich aus, egal ob Microsoft Office oder der eingebaute portable Writer sie erzeugt hat. Ein langer direkter Vergleich beider glich an: bei Word Abstände, Kompatibilitätsmodus und Tabellen; bei Excel Autofit, Einzüge, Rahmen, Druckeinrichtung und voreingestellte Diagramme; bei PowerPoint koreanischen Umbruch, ostasiatische Schriftarten, Fußzeilen, Titelbeschnitte, Schatten und Transparenz; sowie bei PDF Ausrichtung und Tabellenbreiten. Prüfungen melden auf beiden Backends dieselben Probleme, Excel-Diagramme können den Bereich eines anderen Blatts lesen, und `set_chart_data` behält die Verknüpfungen und Reihennamen eines Diagramms.

- Computer Use läuft unter macOS und Linux. Desktop-Builds für diese Systeme enthalten ein natives Backend, das das Protokoll des Windows-Hosts spricht und dieselben Aktionslisten und Limits durchsetzt. Eine Sequenz kann nun auch auf mehrere Elemente einer Beobachtung wirken: Jeder spätere Schritt weist sein Element erneut am Live-Barrierefreiheitsbaum nach, und die Kette stoppt bei einem Fensterwechsel, einem Fehler oder einem deaktivierten oder außerhalb des Bildschirms liegenden Element.

- Die Smartphone-App öffnet und verbindet sich schneller neu und überträgt weit weniger Daten. Das Transkript erscheint direkt nach der ersten Synchronisierung, kurze Wiederverbindungen setzen als Deltas statt mit einer vollständigen Neusynchronisierung fort, das Smartphone spiegelt nur den Tab, den es anzeigt, die eingeklappte Durchlaufprüfung liest Dateinamen und Anzahlen ohne Patch-Text, und langsame Projektsuchen halten andere Aufrufe nicht mehr auf. Eine geöffnet gehaltene Smartphone-App prüft bei der Rückkehr in den Vordergrund auf einen neuen Deploy und übernimmt ihn im Hintergrund, auch mitten in einem Durchlauf.

- Der Daemon braucht weniger Speicher und stockt weniger: Sitzungen speichern nur Geändertes, das Nutzungsbuch arbeitet außerhalb des Hauptthreads, Dateisperren und Git-Aufrufe blockieren ihn nicht mehr, und lange Transkripte werden in 1-MB-Schritten nachgeladen. Desktop und Smartphone rendern gestreamtes Markdown und Touch-Scrolling mit weniger Layouts, und das Transkript der Web-App ruckelt nicht mehr, während Zeilen vermessen werden.

- Die Spracheingabe zeigt an, dass sie sich vorbereitet, bis die Aufnahme wirklich beginnt, wärmt die Transkription schon während des Sprechens auf und transkribiert schneller, ohne die App zu blockieren.

- Tool-Ergebnisse kosten das Modell weniger Tokens. `read` liefert seine Zeilen ohne Zeilennummern – die TUI und der Desktop zeichnen den Seitenstreifen weiterhin –, was bei aufgezeichneten Sitzungen etwa 16 % weniger Tokens bedeutet; Shell- und Task-Hinweise sind kürzer; und Bearbeitungen melden Pfade relativ zum Arbeitsverzeichnis.

- Die Komprimierung trägt in großen Kontextfenstern weniger veraltetes Material mit. Die wörtliche Unterhaltung und der jüngste Tool-Verlauf, die bei einer Komprimierung erhalten bleiben, sind auf 20.000 Tokens begrenzt, statt mit dem Fenster zu wachsen. Ein Browser-Snapshot oder eine Desktop-Beobachtung, die durch eine spätere derselben Seite oder desselben Fensters ersetzt wurde, behält nur ihr Ergebnis und einen Verweis auf das archivierte Original, und ältere Antworten verwerfen ihr undurchsichtiges Anbieter-Replay, behalten aber ihre Tool-Aufrufe und -Ergebnisse.

- Ein kurzzeitig nicht verfügbarer Anbieter beendet den Durchlauf nicht mehr in dem Moment, in dem seine eigenen Wiederholungsversuche ausgehen. Solange noch nichts auf dem Bildschirm erschienen ist, wartet der Durchlauf einige weitere Erholungszyklen von 15 Sekunden bis zu einer Minute ab und folgt dem eigenen Retry-After eines Servers. Wird ein Stream unterbrochen, während die Argumente eines Tool-Aufrufs noch eintreffen, wird dieser Aufruf nicht ausgeführt, und das Modell erhält den Hinweis, den Inhalt auf kleinere Aufrufe aufzuteilen, statt ihn komplett erneut zu senden.

- OAuth für Cursor und Antigravity (Gemini) sind getrennte Schalter unter Einstellungen → Developer, und jeder wird erst aktiv, nachdem Sie das Risiko von Kontoeinschränkungen bestätigt haben, das mit der Nutzung dieses Anbieters über OAuth einhergeht. Die Umgebungsvariable `MIXDOG_DEV_PROVIDERS` schaltet sie nicht mehr ein.

- Die Unterhaltung springt nicht mehr, wenn sich die Leisten über dem Eingabefeld öffnen oder schließen: Sie gleiten über die Bewegung, statt das Transkript auf einmal um ihre volle Höhe zu verschieben, und beim Öffnen einer Sitzung blitzt keine Anzahl der Durchlaufprüfung mehr auf, die einen Moment später wieder verschwindet.

- Das Umbenennen einer Datei oder eines Ordners im Explorer hält die geöffneten Editor-Tabs auf dem neuen Pfad. Eine Datei mit ungespeicherten Änderungen wird abgelehnt, bis sie gespeichert ist, da ihr Puffer zum alten Pfad gehört.

- Studio räumt in großen Mengen auf: die ausgewählten Elemente, alles vor einem Datum, Einträge, deren Dateien fehlen, oder alles einer Art. Unter Einstellungen → Über steht eine Support-Adresse mit den Schaltflächen „Kopieren“ und E-Mail, und der Dialog „Clear browsing data“ des integrierten Browsers wurde entfernt.

- Ein automatischer Goal-Durchlauf, der kein Tool aufruft, wartet jetzt, statt erneut aufzufordern.

## v0.9.173 - 2026-09-22

- Eine wiederhergestellte Nachricht in der Warteschlange behält den Text, den der Daemon bestätigt hat. Das Wiederherstellen veröffentlicht zweimal in einem Atemzug – zuerst die lokale Vermutung, einen Moment später die Antwort des Daemons –, und beide wurden mit der Uhrzeit gestempelt. Landeten sie in derselben Millisekunde, hielt der Prompt die zweite für die erste und behielt die Vermutung, sodass eine bearbeitete Nachricht subtil falsch zurückkommen konnte. Der Prompt folgt jetzt dem Text selbst, nicht nur dem Zeitstempel.

- Zwei Sprünge im selben Augenblick verlieren den zweiten Sprung nicht mehr. Zwei „Gehe zu dieser Zeile“-Anfragen innerhalb derselben Millisekunde trugen denselben Zeitstempel, und der Editor las nur den Zeitstempel, sodass die zweite verworfen wurde und der Cursor in der ersten Zeile stand.

- Eine Suche, die abstürzt, reißt nicht mehr die ganze Suchmaschine mit. Die Engine konnte bereits eine fehlerhafte Anfrage mit einem Fehler beantworten und weiterlaufen, aber der ausgelieferte Build war so kompiliert, dass jeder Absturz den Prozess beendete – wodurch jede andere laufende Suche und der warme Dateiindex verloren gingen. Jetzt überlebt sie, beantwortet diese eine Anfrage mit einem Fehler und behält ihre Caches. Tritt ein Absturz auf, während Dateien gesammelt werden, werden die bereits gesammelten Pfade trotzdem veröffentlicht, statt stillschweigend aus der Antwort zu verschwinden.

- „Anwenden“ und „Löschen“ in der Zeile eines lokalen Anbieters stehen in derselben Zeile. Sie unterschieden sich um zwei Pixel, weil die Zeile ein höheres Eingabefeld mit einer niedrigeren Schaltfläche mischte.

- Beim Aufräumen von Code erfahren Sie, wenn ein Tool nicht das Tool ist, für das Sie es halten. Ist auf Ihrem Rechner ein gleichnamiger Formatter oder Linter erreichbar, der nicht der von Mixdog ausgeführte ist, nennt der Bericht jetzt beide mit Versionen – die Ausführung der anderen Binärdatei sagt nichts über das Ergebnis aus, das Ihnen gezeigt wurde. Ein Aufräumlauf trennt außerdem Befunde in Dateien, die Sie bereits angefasst haben, von Befunden in Dateien, die im Repository unberührt sind, sodass das Anwenden von Korrekturen auf ein ganzes Verzeichnis keine Dateien mehr umschreibt, die Sie nie ändern wollten.

- Das Aktualisieren Ihrer installierten App bricht nicht mehr ab, weil Ihr Virenschutz eine Datei entfernt hat, die das Update ohnehin verwirft. Das Staging entpackte die gesamte installierte App und löschte den Teil, den es ersetzen wollte; ein einziges in Quarantäne verschobenes Renderer-Asset genügte, um den Deploy abzubrechen.

## v0.9.172 - 2026-09-21

- Eine Seite meldet beim Öffnen keine Downloads mehr, die sie nie gestartet hat. Gespeicherte Dateien gehören zur Sitzung, aber jede Seite verfolgte ab null, was sie als gestartet gemeldet hatte, sodass jede später geöffnete Seite den Aufrufer mit dem gesamten Rückstand begrüßte – etwa eine Suchseite, die eine Datei meldete, die ein anderer Tab Minuten zuvor gespeichert hatte. Eine neue Seite weiß von Anfang an, was vor ihrer Existenz geschah; eine Datei, die gespeichert wird, während sie geöffnet ist, erreicht sie weiterhin.

- Eigene Fehler des Browsers gelten nicht mehr als Fehler der Seite. Ein CDP-Aufruf mit Zeitüberschreitung, ein Child-Frame, der nicht angehängt werden konnte, eine Interception, die nicht beantwortet werden konnte – alles wurde als Konsolenfehler der Seite protokolliert, sodass eine Antwort über eine gesunde Website mit `CDP Runtime.evaluate timed out` beginnen konnte, als hätte die Website das protokolliert. Sie bleiben über `console` lesbar, mit `[browser]` markiert, und zählen nicht mehr zu den Fehlern, für die eine Seite verantwortlich ist.

- Eine hinter einem offenen Dialog erreichte Frist sagt das auch. Ein Alert, Confirm oder Prompt friert den Haupt-Thread der Seite ein, sodass der nächste Aufruf mit nichts als der Frist an seiner Zeitüberschreitung starb – und der naheliegende neue Versuch genauso. Der Fehler nennt jetzt den Dialog und seinen Text und sagt, dass er mit `handle_dialog` zu beantworten ist, bevor wieder auf der Seite gehandelt wird.

- Ein clientseitiger Routenwechsel wird mit dem Bildschirm beantwortet, den er erzeugt hat, nicht mit dem, den der Aufrufer verlassen hat. Single-Page-Apps ändern die Adresse mit `history.pushState` und rendern die neue Ansicht einen Moment später; es wird kein Dokument geladen, sodass die Beruhigungsprüfung eine ruhige Seite sah und sofort zurückkehrte – und ein `expect.url` wurde durch die neue Adresse erfüllt, bevor etwas gezeichnet war. Ein Klick auf „Learn“ auf react.dev wurde mit der Startseite unter der Adresse `/learn` beantwortet. Ändert eine Aktion die Adresse ohne Ladevorgang, wartet die Antwort jetzt, bis die Seite ruhig ist, und eine URL-Bedingung darf das nicht abkürzen. Gemessen am Real-Device-Harness: Die Latenzen von navigate, click und snapshot sind unverändert, weil nur Routenwechsel innerhalb desselben Dokuments die zusätzliche Wartezeit erhalten.

- Ein WebSocket-Detail zeigt die tatsächlich gesendete Upgrade-Anfrage. Nur die Adresse und die Handshake-Antwort wurden aufgezeichnet, sodass `network` mit einem leeren Abschnitt der Anfrage-Header antwortete – und ein abgelehntes Upgrade lässt sich meist durch `Origin`, `Sec-WebSocket-Protocol` oder ein Cookie erklären. Zugangsdaten bleiben geschwärzt.

- Ein Klick, der einen Tab öffnet, wird nicht mehr als wirkungsloser Klick gemeldet. Ein Link mit `target="_blank"` lässt das aktuelle Dokument unberührt, sodass die Antwort „No observable change“ lautete und den Aufrufer anwies, nach einem verdeckenden Element zu suchen – während die soeben geöffnete Seite unerwähnt in `list_tabs` stand. Die Antwort nennt jetzt die geöffnete Seite und wie man darauf handelt.

- `drag` akzeptiert snapshotfreie Ziele wie jede andere Zeigeraktion. Seine beiden Enden akzeptierten nur Refs oder rohe Koordinaten, und die Elemente, die eine Seite ziehbar macht – Karten, Listenzeilen, Ablagezonen –, tragen oft keinen zugänglichen Namen und damit keinen Ref, sodass das Verschieben eines Elements erst einen visuellen Snapshot erforderte, selbst wenn der CSS-Selektor bekannt war. `target` und `dropTarget` benennen jetzt die beiden Enden und werden gemeinsam in einer Beobachtung aufgelöst; Refs und Koordinaten funktionieren wie bisher, und beide Enden müssen weiterhin auf dieselbe Weise adressiert werden.

- Eine gespeicherte Datei wird nicht mehr als fehlgeschlagene Anfrage gemeldet. Eine Adresse, die zu einem Download wird, bricht ihre eigene Navigation ab, und Chromium meldet diesen Abbruch als `net::ERR_ABORTED`, sodass eine Antwort, die den Download aufführte, ihn auch als jüngsten Netzwerkfehler aufführte. Abgebrochene Anfragen – Downloads, von der Seite verworfene Fetches, durch eine andere ersetzte Navigationen – bleiben über `network` lesbar, werden aber nicht mehr ungefragt als Fehler der Seite gemeldet; eine tatsächlich fehlgeschlagene Anfrage weiterhin schon.

- Eine `brief`-Antwort macht aus einem ausgefüllten Feld nicht mehr eine seitenweite Änderung. Sie vergleicht mit der vorherigen Beobachtung des Aufrufers, und wenn diese begrenzt oder gefiltert war, hatte sie den Rest der Seite nie gemeldet – sodass jedes Element außerhalb als „changed or new“ aufgeführt wurde. Das Ausfüllen dreier Felder in einem Formular wurde mit fünfzehn Elementen beantwortet, die Eingabe eines Suchworts mit hundertsechsundvierzig. Die Antwort trennt jetzt, was die Aktion nachweislich geändert hat, von dem, was die frühere Beobachtung schlicht nie abdeckte, und sagt, wie viel von der Seite diese Beobachtung enthielt. Ausgelassen wird in beiden Fällen nichts.

- Anfrage-Header in `network` sind die tatsächlich gesendeten. Chromium meldet zuerst einen vorläufigen Satz und fügt Sprache, Kodierung, Client Hints und Cookies danach hinzu, sodass ein Anfragedetail zwei Header zeigen konnte und aussah, als hätte die Seite nie koreanische Inhalte angefragt. Der spätere Satz wird zusammengeführt; Zugangsdaten werden weiterhin benannt und nie angezeigt. Header-Namen sind nicht von der Groß-/Kleinschreibung abhängig, und die beiden Berichte schreiben sie unterschiedlich, deshalb behält die Zusammenführung pro Header einen Eintrag – die Schreibweise und den Wert, die tatsächlich übertragen wurden –, statt `User-Agent` und `user-agent` aufzuführen, als hätte die Anfrage beide getragen.

- Websites sehen Browser Use als den Chrome-Build, der sie rendert. Die Agent-Zeichenfolge trug weiterhin die Desktop-App-Version und die Electron-Runtime, während die Client Hints, die dieselben Seiten erhielten, allein Chromium nannten; GitHub beantwortete diesen Widerspruch mit einer Anmeldeschranke auf einem öffentlichen Repository. Die Browser-Partition präsentiert jetzt die schlichte Chrome-Zeichenfolge – ein Fingerabdruck weniger und weniger Umwege wegen „unsupported browser“ –, und ein emulierter User-Agent hat weiterhin Vorrang, wenn eine Aufgabe einen verlangt.

- Seiten, die ständig Frames anhängen, lassen sich wieder beobachten. Portale und Nachrichten-Startseiten öffnen Werbeplätze und Widgets in Schüben, und ein Snapshot, der mitten im Schub begann, gab früher mit „frame topology changed during observation“ auf – reproduzierbar beim ersten und zweiten Versuch. Beobachtungen haben keine Nebenwirkungen, daher wartet der Collector jetzt kurz, bis sich der Schub beruhigt, und liest erneut, bis zu einer kleinen Obergrenze, statt dem Aufrufer einen Fehler für eine Seite zu liefern, die lediglich beschäftigt war. Schlägt ein Lesevorgang dennoch fehl, sagt die Antwort jetzt, dass die Seite geladen ist und nur das Lesen fehlschlug, sodass der nächste Schritt darin besteht, erneut zu beobachten, statt eine einwandfreie Seite aufzugeben.

- Eine Seite meldet nur ihre eigenen Fehler. Anfragen und Konsolenfehler des vorherigen Dokuments blieben in den Protokollen, sodass ein Snapshot einer gesunden Seite abgebrochene Anfragen der zuvor besuchten Website auflisten konnte und `console` auf einer sauberen Seite mit den Fehlern der vorherigen Seite antworten konnte – beides schickte den Leser einem Fehler hinterher, der nicht da war. Das Laden eines neuen Dokuments löscht sie; die Navigation innerhalb desselben Dokuments behält sie, weil nichts neu geladen wurde.

- Display-Wettläufe bei Browser Use sind keine Fehler mehr. Eine Aufnahme, die gegen eine Navigation oder eine Fenstergrößenänderung verliert, antwortet jetzt mit einer Resample-Markierung statt mit einem Fehler, denn der Bereich würde ohnehin erneut anfragen, was die Seite als Nächstes zeigt. Gewöhnliches Surfen füllte früher das App-Protokoll mit Aufnahmefehlern – siebzehn in einem Harness-Lauf, jetzt keine –, und ein gekoppeltes Smartphone meldete denselben Wettlauf als „could not connect to browser screen“; es tastet jetzt in der aktiven Taktung neu ab und meldet nur ein Display, das tatsächlich keine Fortschritte mehr macht.

- Browser-Use-Browserdaten löschen. Der Browserbereich hat eine Radiergummi-Schaltfläche, die den Cache, die von Websites auf diesem Gerät gespeicherten Daten und Cookies entfernt, jeweils als eigene Entscheidung: Der Cache ist vorausgewählt, weil sein Verlust nur ein langsameres Neuladen kostet, während Cookies Sie von jeder Website abmelden und nie die Vorgabe sind. Jeder Bereich wird für sich gelöscht, sodass ein Fehler als Fehler gemeldet wird, statt hinter den erfolgreichen Bereichen zu verschwinden. Das Löschen von Cookies schreibt außerdem die versiegelte Datei neu, die Sitzungsanmeldungen über Neustarts hinweg trägt, sodass eine gelöschte Anmeldung beim nächsten Öffnen der App nicht zurückkehrt – und wenn diese Datei nicht neu geschrieben werden kann, werden Cookies als nicht gelöscht gemeldet statt als erledigt. Bisher wuchs die gemeinsame Partition auf der Festplatte ohne Möglichkeit, Platz zurückzugewinnen.

- Die `performance`-Metriken von Browser Use melden den Speicher des Prozesses, der die Seite zeichnet, nicht nur den JavaScript-Heap: Eine Seite, deren Bilder und Ebenen den Speicher belegen, sah früher klein aus. Die Messung nennt den Prozess, da ein Renderer mehrere Seiten derselben Website zeichnen kann.

- Die Domain-Richtlinie von Browser Use erfasst Peer-Verbindungen. Wenn ein Betreiber die Domains einschränkt, die eine Seite erreichen darf, umgeht WebRTC den Filter nicht mehr über STUN und TURN: Peer-Verbindungen werden in der Seite und in jedem Child-Frame abgelehnt. Ohne Domain-Richtlinie ändert sich nichts, und dies bleibt eine Eindämmung für Seitencode, keine Netzwerkgrenze.

- Element-Screenshots in Browser Use. `snapshot mode=visual` akzeptiert `ref` oder `target` und liefert dieses Element als eigenes Bild. Die Box wird in CSS-Pixeln des obersten Dokuments gemessen – Frames im selben Prozess rechnen ihren Versatz seitenseitig ein, ein Cross-Origin-Frame addiert seinen Sitzungsversatz ohne den Hit-Test, der die Eingabe schützt, weil ein Bild nichts auslöst und ein Frame unter einer CSS-Transformation trotzdem eines verdient –, und der Ausschnitt wird mit dem Verhältnis von Bild zu Viewport skaliert, sodass er auch auf einem gezoomten oder hochauflösenden Display stimmt. Ein Element, das höher oder breiter als das Fenster ist, wird aus der Dokumentaufnahme statt aus dem Viewport ausgeschnitten, sodass eine lange Tabelle oder ein langer Artikel vollständig ankommt, statt an der Falz zu enden; nur eine zu große Seite fällt auf den sichtbaren Teil zurück und sagt das. Das Bild dient nur der Inspektion: Es wird nie als Koordinaten-Grounding gebunden, denn der Ref bleibt der Weg, auf das Element zu handeln. `mode=semantic`, `fullPage` und `format=pdf` lehnen ein Ziel ab, statt es zu ignorieren.

- Eingabetreue bei Browser Use. `drag` schließt jetzt das eigene HTML5-Ziehen einer Seite ab: Chromiums Drag-Interception übergibt die Nutzlast, die die Seite gestartet hat, und die Geste endet als `dragEnter`/`dragOver`/`drop`, worauf eine Kanban-Karte, eine sortierbare Liste oder eine Datei-Ablagezone tatsächlich hört; Seiten, die nur Mausereignisse verfolgen, behalten den bisherigen Weg. `type` sendet pro Zeichen ein echtes Tastenereignis statt die ganze Zeichenfolge einzufügen, sodass tastenanschlaggesteuerte Autovervollständigung und Kombinationsfelder reagieren, während Zeichen außerhalb des US-Layouts (Koreanisch, Emoji) weiterhin als Text eingefügt werden. `press` sendet die US-Tastencodes für Satzzeichen (`.` war Delete, `-` war Insert), verhindert, dass ein Tastenkürzel ein Zeichen tippt, und leitet Shift nicht mehr aus einem Großbuchstaben ab, was `Control+A` zu `Control+Shift+A` gemacht hatte. `upload` legt Dateien auf einem Element ab, das nie einen Dateiauswahldialog öffnet, mit einer Schutzvorrichtung, die ein unbehandeltes Ablegen neutralisiert – sonst navigiert der Browser die Seite zur abgelegten Datei –, und meldet unmissverständlich, wenn nichts es akzeptiert hat.

- Beobachtungstreue bei Browser Use. `scroll text=` durchsucht Frames und Shadow Roots wie `read` und `expect`, wählt über sie hinweg einen Treffer und scrollt nicht mehr zu einem eingeklappten Element. `expect.text` normalisiert Leerzeichen innerhalb einer Zeile, behält aber Zeilenumbrüche, sodass eingerücktes Markup passt, während zwei getrennte Blöcke nie zu einem Satz verschmelzen. Konsolendiagnosen behalten, was eine Seite protokolliert hat: Objektargumente kommen als lesbare Vorschau statt als leere Nachricht an, Einträge nennen das Skript und die Zeile, die ein Leser öffnen würde, und ein nicht abgefangenes nacktes `throw` trägt seine Position. Snapshots markieren `aria-hidden`, ein fehlgeschlagenes natives `select` listet die gefundenen Optionen auf, und `aria-labelledby` wird innerhalb eines Shadow Roots aufgelöst.

- Browser Use zählt die Diagnosen, die nicht hineinpassten. Ein Seitenbericht zeigt die drei neuesten Konsolenfehler und Netzwerkfehler, was wie die ganze Geschichte wirkte: Zwölf Fehler kamen als drei an. Der Bericht nennt jetzt die Gesamtzahl und verweist auf `console` oder `network`, sobald die Liste begrenzt ist.

- Browser Use räumt ein, wenn ein Seitenauszug vorzeitig endet. Der sichtbare Text in einem Snapshot ist begrenzt, und der Bericht sagte nur „condensed“, sodass ein langer Artikel aussah, als wäre der Auszug die ganze Seite. Beide Snapshot-Wege – die Barrierefreiheitsaufnahme und der DOM-Fallback – markieren jetzt einen abgeschnittenen Auszug, und der Bericht nennt, wie viel er enthält, und sagt, dass die Seite mehr enthält.

- Anhänge melden die Größe des tatsächlich erzeugten Bildes. Das Einpassen eines Bildes in ein Vision-Patch-Budget beschneidet die Ränder einzeln, was eine Box verlangen kann, die das Bild nicht ausfüllt; die Ausgabe war dann kleiner als die daneben gemeldete Größe, und über diese Größe abgebildete Koordinaten waren falsch. Die Größenänderung meldet jetzt die Abmessungen des erzeugten Bildes.

- Browser Use sagt, wo ein Seitenskript fehlgeschlagen ist. `evaluate` behielt nur die erste Zeile des Browserfehlers, sodass ein mehrzeiliges Skript `TypeError: ...` meldete, ohne dass sich etwas lokalisieren ließ. Der Fehler trägt jetzt den innersten Stack-Frame mit sich, und der Integrations-Harness legt die Position fest, die ein throw in einer späteren Zeile meldet.

- Browser Use benennt ein PDF, statt eine leere Seite zu melden. Das Öffnen eines Links zu einem PDF übernahm die Adresse, aber der Gast hat dafür keinen Viewer, sodass der Snapshot eine unbenannte Seite ohne Text zeigte und Konsolenrauschen über ein blockiertes Viewer-Stylesheet – nichts, was sagt, was passiert ist. Der Seitenbericht gibt jetzt an, dass das Dokument ein PDF ist, das dieser Browser nicht anzeigen kann, und dass die Datei über ihre URL gelesen werden muss; die Fehler, die Chromiums eigene mitgelieferte Komponenten für ihre `chrome-extension://`-Ressourcen auslösen, erscheinen nicht mehr als Konsolen- oder Netzwerkfehler der Seite. Der Integrations-Harness deckt die Navigation, den ruhigen Bericht und einen späteren Snapshot der Seite ab.

- Browser Use lässt `close_tab` nicht mehr am sichtbaren Tab abprallen. `list_tabs` gibt die sichtbare Seite mit einer gewöhnlichen Seiten-ID aus, sodass `close_tab` darauf mit `unknown background tab "p12"; call list_tabs` beantwortet wurde – dem Listing, das die ID geliefert hatte. Die Ablehnung sagt jetzt, dass die Seite zum Browserbereich gehört, und verweist darauf, sie anderswohin zu navigieren oder `hide` zu verwenden; nicht zugeordnete Namen melden weiterhin einen unbekannten Hintergrund-Tab.

- Browser Use sagt, was eine Verlassen-Bestätigung tatsächlich bewirkt hat. Eine Seite, die ungespeicherte Arbeit schützt, stoppte eine Navigation mit einem `beforeunload`-Dialog, und die Antwort verlangte `handle_dialog` – aber Chromium beantwortet diese Bestätigung selbst, sodass der Aufruf immer mit „no JavaScript dialog is currently open“ zurückkam, während die Wiederholung der Navigation dieselbe Anweisung wiederholte. Die Antwort sagt jetzt, dass die Navigation abgebrochen wurde und die Seite blieb, dass nichts mehr zu beantworten ist und dass die Arbeit, die die Seite hält, zuerst abgeschlossen oder verworfen werden muss; der Integrations-Harness hält die gesamte Abfolge fest, einschließlich der Navigation, die durchgeht, sobald der Schutz weg ist.

- Die Locale-Emulation von Browser Use erreicht den Server. `emulate locale` setzte allein `navigator.language`, sodass die Seite weiter die alte Sprache anfragte und Websites Inhalte aushandelten, denen die Emulation widersprach; jetzt wird die Locale auch als `Accept-Language` übermittelt, und ihr Löschen stellt die browsereigene Aushandlung wieder her.

## v0.9.171 - 2026-09-18

- Release-Wiederherstellung: Das bereitgestellte Produktions-Relay-Artefakt ist nur noch am Lauf ausgerichtet (`production-relay-<run_id>`) und wird mit `overwrite: true` hochgeladen. Der Name trug den Run-Versuch, aber ein teilweiser erneuter Lauf behält den erfolgreichen Job `stage-production-web-relay` bei, während er `deploy-production-web-relay` als abhängigen Job des fehlgeschlagenen Jobs erneut ausführt, sodass das versuchsbezogene Artefakt nie existierte und der Deploy an „Artifact not found“ starb, bevor er die Produktion erreichen konnte. Genau so veröffentlichte v0.9.170 sein GitHub-Release und das npm-Paket, ohne das Web-Relay zu deployen. `overwrite: true` verhindert, dass ein vollständiger erneuter Lauf, bei dem der Stage-Job tatsächlich erneut läuft, mit dem Artefakt des früheren Versuchs kollidiert, und das Release-Gate prüft sowohl den Namen als auch das Überschreiben.

## v0.9.170 - 2026-09-17

- Konsolidierung des System-Prompts. Jede Regel hat jetzt einen einzigen Besitzer: Die gemeinsame Ebene (`rules/shared/*.md`) ist ausschließlich Tool-Richtlinie und beginnt mit `# Tool Calls` (Batching zuerst; `05-parallel-calls.md`), die Lead-Rolle ist eine Datei (`rules/lead/LEAD.md`: Kommunikation mit dem Nutzer, Briefing von Agenten und Abschlussbenachrichtigungen hinter `<!-- tools: agent -->`, Ton), und der gemeinsame Agentenvertrag ist eine Datei (`rules/agent/AGENT.md`: Befehlskette, keine Selbstverifizierung, Englisch, Form der Übergabe). `00-general.md`, `02-persona.md`, `lead-brief.md`, `00-core.md`, `00-common.md` und `75-goal.md` entfallen – ihre weiterhin gültigen Sätze wanderten in die Datei, der sie gehören, und Sätze, die eine Tool-Beschreibung bereits enthält (`load_tool`, `Skill`, `goal`, `memory`-Genehmigung, `task wait`, `code_graph`-Outline, Form des read-Aufrufs, Git-Routing, Browser-/Computer-Routing), stehen nur dort. Die Rangfolge gilt pro Rolle: die letzte ausdrückliche Anfrage des Nutzers für Lead, das letzte Briefing von Lead für Agenten. Die Präambelregel von Lead nennt jetzt ihren Grund (der Nutzer sieht nur Ihren Text) und verlangt eine Zeile statt einer Wortzahl; die Briefing-Regel besagt, dass ein Agent die Unterhaltung nie sieht, dass Erkenntnisse zu Pfaden, Zeilen und der genauen Änderung zusammengeführt werden („based on your findings“ nie) und dass das Ergebnis eines Agenten nie vorhergesagt wird. Regeln zu destruktiven Aktionen, die über vier Abschnitte verteilt waren, stehen in einem einzigen Abschnitt `# Destructive Actions`. Rollendateien (`agents/*/AGENT.md`) lassen die Blocker-/Übergabesätze weg, die der Vertrag besitzt; `maintainer` erhält Name und Beschreibung im Frontmatter. Output-Styles: Die Überschrift `## Depth` ersetzt `## Depth Variation`, und die Formulierung zu Fortschrittsberichten steht nur in den Lead-Regeln. Der Default-Workflow enthält den Reviewer-Fallback-Absatz nicht mehr; er reist mit dem Orchestrierungsmodus-Block, den delegierende Modi einfügen. Tool-Beschreibungen: `edit` verweist nicht mehr auf `apply_patch` auf Oberflächen, die es herausgefiltert haben, `shell` sagt, dass Git nur dann an `git` geht, wenn dieses Tool vorhanden ist, `read`/`grep` lassen Byte-Obergrenzen weg, die die Runtime ohnehin meldet, und `code_graph` stellt klar, dass `symbols` die Outline ist. Anbieter, die die Runden-Erinnerung selbst liefern (`anthropic-oauth` als durchlaufbezogene Systemnachricht, `cursor` über sein Relay), deklarieren `deliversRoundReminder`, sodass der Runtime-Kanal still bleibt – Cursor-Sitzungen erhalten die Batching-Erinnerung nicht mehr zweimal pro Runde. Die Herkunftsprüfung des Batching-Hinweises normalisiert Pfadtrennzeichen und akzeptiert ein Verzeichnis, das im vorherigen Ergebnis als Präfix eines tieferen Pfads gezeigt wurde, sodass ein Folgeaufruf zu einem Pfad, den das letzte Ergebnis enthüllt hat, nicht mehr als unabhängiger Einzelaufruf gilt (vorher zwei Fehlalarme pro Sitzung). Das `setup`-Route-Schema gibt `contextPercent` als begrenzte Ganzzahl an (der Executor verlangt weiterhin ein Vielfaches von 10), damit Gemini keinen nicht darstellbaren Enum-Platzhalter mehr erhält. Veraltete Testerwartungen, die der Batching-Commit hinterlassen hat, wurden aktualisiert, und zwei zeit-/umgebungsabhängige Tests wurden deterministisch gemacht. Der Projekt-Skill `gamerscroll-article` ist auf sein Projekt beschränkt.
- GitHub-Releases tragen jetzt den CHANGELOG.md-Abschnitt der Version als Notizen, gefolgt vom Vergleichslink; der Entwurf verließ sich bisher auf die von GitHub generierten Notizen, die nur gemergte PRs auflisten und die Seite mit einem nackten `Full Changelog`-Link zurückließen, weil Deploy direkt auf main committet.
- Tool-Batching: Nach drei aufeinanderfolgenden Einzelaufruf-Runden eines Tools, deren Aufrufe einander nicht brauchten (kein Argument aus dem vorherigen Ergebnis, kein Schritt, der hinter eine Mutation geordnet ist; ein anderes Tool startet die Serie neu, sodass read → shell → apply_patch nie gemeldet wird; Task-Waits, Computer Use, Browser-Schritte und Schema-/Skill-Ladevorgänge zählen nie), oder nach einer Runde gleicher Tool-Aufrufe, die sich nur in einem Array-Feld unterscheiden, hängt die Runtime eine kurze `<system-reminder>` an, die die Array-Argumente auf der Tool-Oberfläche der Sitzung nennt; sie wiederholt sich, sobald das Muster wiederkehrt, und nur eine gebündelte Runde löscht sie (aufgezeichnet als `batching_nudge`). Ein einzelner `read` einer Datei direkt nach einer grep-/code_graph-/glob-/find-Runde, die mehrere Dateien gefunden hat, erhält die gefundene Menge in der Form zurück, die ein `read`-Aufruf annimmt (`[{file_path, offset, limit}, …]`; bei Anbietern, deren read-Schema nur Pfad-Strings akzeptiert, ein read pro Datei in derselben Antwort), aufgezeichnet als `located_sites`: Eine aufgezeichnete Sitzung mit Gemini 3.8 Flash fand Dateien 13-mal mit grep und las sie trotzdem Fenster für Fenster (63 Lesevorgänge, 20 von 28 Dateien zwei- oder mehrfach gelesen). Die Beschreibungen von `read` und `grep` sagen jetzt, was der Batch ist – jede Datei und jeder Bereich, die Sie berühren werden, vor dem Bearbeiten, in einem Aufruf –, und die Fußzeile des fensterweisen Lesens verlangt einen breiteren Lesevorgang statt des nächsten Fensters. Die gemeinsamen Regeln geben die Reihenfolge der Arbeit an Dateien jetzt einmal an (`# Tool Calls`: nur auflisten, wenn der Umfang unbekannt ist → jede Stelle lokalisieren → eine Lesestufe aus `{file_path, offset, limit}`-Fenstern, ≤10 pro Aufruf → jede Bearbeitung in einer Antwort → eine Verifizierung) und entfernen die Sätze, die Teile davon früher an drei Stellen sagten; die Beschreibungen von `read`, `grep`, `edit`, `apply_patch` und `code_graph` schrumpfen auf diesen Vertrag (code_graph von ca. 150 auf ca. 90 Wörter), und die Smart-Cap-Markierung eines fensterweisen Lesens nennt die Form mit lokalisierten Fenstern; ein weiterer Durchgang kürzt Parameterprosa, die die Regeln oder interne Details wiederholte (`Skill`, `find`, `cwd`, `git`, `code_graph.mode`, `grep.path`/`text`, `include_noise`, der PowerShell-Spickzettel von shell und `timeout_ms`) – die Tool-Oberfläche von Lead sinkt von 13,4 KB auf 12,7 KB. Acht-Aufgaben-Läufe mit GPT-5.6 vorher und nachher bleiben bei 8/8 mit demselben Rahmen aus Runden, Zeit und Kosten; die eine unterwegs gefundene Regression (eine Backup-Runde für schreibgeschützte Eingaben und `git log`-Überblicke, nachdem zwei schützende Klauseln gestrichen wurden) ist behoben. Die Backup-Regel sagt jetzt, wohin die Kopie gehört – in dieselbe Antwort wie die erste Inspektion, nie in eine eigene Runde –, weil „inside the first inspection call“ GPT-5.6 pro Acht-Aufgaben-Lauf 2,8 reine Backup-Runden öffnen ließ, wenn die erste Inspektion ein `read`- oder `git`-Aufruf war; mit korrigierter Formulierung öffnete es keine und bündelte jedes Backup mit dieser Inspektion. Die Serien-Erinnerung behandelt ein Array innerhalb eines einzelnen Aufrufs nicht mehr als Batch: Ein aufgezeichnetes Review mit Gemini 3.8 Flash führte fünfzehn Einzelaufruf-Runden aus, abwechselnd mit ein- und zweibefehligen `git`-Aufrufen, und verdiente die Erinnerung nie, weil jede Array-Runde die Serie zurücksetzte. Die Herkunftsprüfung merkt sich außerdem sechs Runden statt zwei, sodass eine Dateiliste aus `git diff --name-only`, die Eintrag für Eintrag in je einer Runde abgearbeitet wird, nicht mehr jeden Eintrag als Ergebnis des vorherigen Diffs wertet. Zwei weitere Runtime-Erinnerungen: `late_locating` (eine Suche nach einem read, der nichts daraus übernommen hat) und `located_sites`, das ein Fenster pro lokalisierter Stelle übergibt – einschließlich code_graph-`(Lstart-end)`-Zeilen –, bei mehr als zehn Fenstern auf mehrere read-Aufrufe aufgeteilt. Routen-Richtliniendateien (`rules/routes/*.md`) deklarieren jetzt zusätzlich zu ihren statischen Regeln eine einzeilige `turn-reminder:` (einmal im abschließenden `<system-reminder>`-Block des Nutzer-Durchlaufs gelesen, vor der ersten Antwort des Durchlaufs) und eine einzeilige `round-reminder:`; die Agentenschleife löst Letztere pro Anbieter/Modell auf, und sie erreicht das Modell nach jeder Tool-Runde – als durchlaufbezogene Systemnachricht von Anthropic (`clear_at: next_user_message`) bei `anthropic-oauth`, dem Muster, das Anthropic für Claude Fable 5.1 dokumentiert, oder anderswo als Runtime-`<system-reminder>` nach Einzelaufruf-Runden (`per_round`). Die Fable-5.1-Erinnerung wandert von einer hartkodierten Anbieterkonstante in die Routendateien; unter dem früheren Satz aufgezeichnete Verläufe spielen sie byte-genau ab. Eine Datei, `routes/common.md`, trägt die Batching-Erinnerungen für jede Route (eine unbeschränkte Datei ist die Basis; eine Datei, die `models:` oder `providers:` benennt, ergänzt diese Zeile für ihre Routen, statt sie zu ersetzen) – Gemini macht einen Aufruf pro Runde, sobald Tool-Ergebnisse eintreffen, Grok bündelt Aufrufe, nutzte aber nie Array-Argumente: Seine abgeflachten Tool-Schemas behielten bei jedem Feld, das einen oder mehrere Werte annimmt, nur den skalaren Zweig (`read.file_path`, `grep.pattern`, `git.command`, …). Das Abflachen für Grok behält jetzt den Array-Zweig solcher Felder (ein Wert reist als einelementiges Array) und sagt das in der Feldbeschreibung, sodass der Batching-Vertrag auch bei diesem Anbieter gilt. Die gemeinsamen Regeln erhalten einen Abschnitt `# Parallel Tool Calls`, der den Vertrag klar benennt (aufgezeichnete Sitzungen mit Gemini 3.8 Flash gaben in 105/105 Runden einen Aufruf pro Runde aus; mit dem Abschnitt bündelte ein Headless-Lauf vier Dateien und git in einer Antwort). Anbieter-/modellgebundene Regeln werden aus `rules/routes/*.md` über das Frontmatter `providers:` / `models:` geladen und nach den gemeinsamen Regeln in BP1 gerendert. `MIXDOG_ANTIGRAVITY_DUMP_DIR=<dir>` schreibt jeden Antigravity-Request-Body (Inhalte, Tools, Konfiguration; nie Header oder Tokens) zur Wire-Inspektion, das Gemini-Gegenstück zu `MIXDOG_OAI_WS_DUMP_DIR`; `mixdog exec` reicht außerdem `MIXDOG_XAI_CACHE_TRACE` und `MIXDOG_XAI_RESPONSES_CACHE_SCOPE` für xAI-Cache-Tests durch.
- xAI-Responses-Anfragen senden standardmäßig keinen `prompt_cache_key` pro Sitzung mehr (`MIXDOG_XAI_RESPONSES_CACHE_SCOPE` ist jetzt standardmäßig `none`, der literale Body von Grok Build): Der Sitzungsschlüssel teilte den Service-Cache in Spuren auf und maß zwei kalte Runden pro Lauf statt einer sowie keine sitzungsübergreifende Präfix-Wiederverwendung. `session` und `prefix` bleiben wählbar. `MIXDOG_ANTIGRAVITY_FC_MODE=AUTO|ANY|VALIDATED` überschreibt den Function-Calling-Modus von Antigravity für A/B-Läufe, und `benchmarks/terminal-bench-2.1/analysis/tool-batching-by-model.mjs` meldet Raten von Mehrfachaufrufen und Array-Argumenten pro Modell aus `agent-trace.jsonl`.
- `mixdog exec` bindet das im Provider-Accounts-Pool des Hosts ausgewählte OAuth-Konto (die Zugangsdaten, die die Anmeldung heute schreibt) und fällt auf die einzelne Legacy-Zugangsdatei zurück; bisher wurde nur die Legacy-Datei oder ein expliziter `*_CREDENTIALS_PATH` akzeptiert, sodass Hosts mit reinem Pool mit „credentials are unavailable“ scheiterten. `mixdog exec` sitzt außerdem nicht mehr 2–4 Minuten nach seiner Antwort fest, bevor es `result` ausgibt: Das Entfernen der unberührten Wurzel wurde unter Windows für das volle rmSync-Budget wiederholt (50 lineare Wiederholungen ≈ 128 s, zweimal, wenn der Postmaster-Pfad es erneut ausführte), während das SQLite-Handle des Nutzungsbuchs und die `pg.log` eines auslaufenden Memory-Daemons noch offen waren. Das Buch wird vor dem Entfernen geschlossen, und exec übergibt ein Budget von 10 Wiederholungen (≈5,5 s) (`cleanup({ rootRemovalRetries })`). Ein verbliebenes Stammverzeichnis wird später durch die regelmäßige Bereinigung verwaister Verzeichnisse entfernt.

## v0.9.169 - 2026-09-16

- Code Tidy: Die Installation lädt jetzt die Kern-Engines (Biome, ruff, shfmt, shellcheck, PSScriptAnalyzer) mit Fortschrittsanzeige herunter, und die eingebaute Karte listet jede Engine mit Version, Sprache, Quelle und Größe auf; später von einem Projekt aufgenommene Engines erscheinen in derselben Liste. Zum Tidy-Zeitpunkt fehlende Engines werden standardmäßig automatisch heruntergeladen (`tidy.downloads` beachtet weiterhin `ask` und `never`). PSScriptAnalyzer ist ein per sha256 verifizierter verwalteter Download aus der PowerShell Gallery statt eines reinen Host-Moduls, und C# erhält einen echten dotnet-format-Runner. Korrekturen: Diff-Header von rustfmt 1.9 und `\\?\`-Pfade werden geparst, große Biome-Berichte kollabieren bei gestückelter Ausgabe nicht mehr auf null Befunde, die Behebbarkeit wird über `biome explain` klassifiziert, und die Regel für Verlaufskommentare entfernt nur Kommentare, die vollständig aus Verlauf bestehen, und reicht nie über den Kommentar hinaus (sie konnte die nächste Anweisung löschen).
- Seitenleistenzeilen teilen sich ein Statusetikett neben dem Titel für Built-ins, Plugins, Skills, MCP-Server, Zeitpläne, Webhooks und Agenten: nichts, wenn aktiviert, sonst `Not used`, `Not installed`, `Installing… N%`, `Failed` oder `Not connected`. Deaktivierte Agenten behalten ihre Modellzeile.
- FastDirect weigert sich, eine `app.asar` neu zu packen oder zu installieren, deren Produktionsabhängigkeitsschluss unvollständig ist, und fällt auf einen vollständigen Build zurück, sodass ein defekter Updater (`Cannot find module 'graceful-fs'`) nicht mehr von jedem inkrementellen Update geerbt wird.
- Abgeschlossene Agent-Worker werden nicht mehr durch Sitzungsscans oder die Desktop-Agentenliste wiederbelebt; neu registrierte beendete Sitzungen behalten ihre echte Endzeit, sodass Leases ablaufen, statt jede Stunde neu zu starten.
- Die Orchestrierungsmodi `none`, `focused`, `balanced` und `swarm` ersetzen den Solo-Workflow und werden pro Sitzung gewählt; die Einstellungen sind lokalisiert.
- Desktop: Lokale Pfadlinks in Markdown öffnen sich im Editor, und der Editor öffnet Dateien außerhalb des Projekts.
- Browser Use serialisiert Snapshots pro Seite und härtet die Pfade für Beruhigung und Aufnahme.
- Computer Use: Ein eingefrorener Overlay-Renderer wird stillgelegt und ersetzt, der Eingabe-Wiederherstellungszustand übersteht den Wechsel, und die Overlay-Fixtures beenden sich auf einem Rechner mit einem Display nicht mehr vorzeitig.
- Shell: PowerShell-Hosts blockieren `grep`, `sed` und `awk` im Preflight nicht mehr hart; die Tool-Beschreibung verweist stattdessen auf die dedizierten Tools. Regeln, Skills, README und das neue `docs/context-efficiency.md` wurden aktualisiert.
- Das Repository wird mit Biome 2.5.13 (`biome.json` legt den bestehenden Stil fest), rustfmt, dotnet-format und PSScriptAnalyzer formatiert; ungenutzte Importe, tote Helfer und nur dateiintern verwendete Exporte wurden entfernt.

## v0.9.168 - 2026-09-16

- Das Schließen einer Computer-Use-Sitzung sendet immer ihre eigene Freigabeanfrage. Die spekulative Freigabe des Leerlauf-Timers wurde früher geerbt, wenn sie noch unterwegs war, sodass eine abgelehnte frühe Freigabe die Worker- und Fensteransprüche der schließenden Sitzung bis zum Neustart der App festhalten konnte.

- Computer-Use-Overlay: zwei Bedienelemente, Stopp und Fortsetzen. Die Pause-Schaltfläche entfällt (das Berühren des Desktops übergibt die Kontrolle bereits an den Nutzer); die Pille zeigt jetzt, warum ein Bedienelement nicht verfügbar ist oder warum eine Anfrage fehlgeschlagen ist, statt stumm zu reagieren. Stopp behebt einen eingerasteten Bereinigungsfehler, sobald jeder Eingabe-Worker beendet ist, sodass der Host keinen App-Neustart mehr braucht, und die Bestätigung des Worker-Exits wartet bis zu 5 Sekunden statt 1.
- Computer Use nimmt ein Fenster von seiner eigenen gerenderten Oberfläche auf, statt den Desktop zu kopieren, mit einem begrenzten Aufnahmebudget; eine unbestätigte Ressourcenfreigabe legt diesen Worker still. Hintergrund-Tastatur und -Eingabe werden vor dem Senden jeder Eingabe geprüft, sodass eine nicht unterstützte Route nichts tut. Ein neuer Befehl wartet, bis die vorherige Sitzungsfreigabe bestätigt ist. Stopp wartet außerdem unabhängig von der nativen Eingabebereinigung auf den Abbruch des Agenten-Durchlaufs.
- Browser-Use-Wartezeiten beachten Abbrechen und weigern sich, eine URL mit Text eines späteren Dokuments zu vermischen; eine fehlgeschlagene Wiederherstellung eines Ganzseiten-Screenshots ist endgültig. CSS-Selektoren behalten innere Leerzeichen, lehnen übergroße Treffermengen ab und adressieren jeden Treffer eindeutig. Gleichzeitige Downloads teilen sich eine Byte-Gesamtsumme pro Sitzung; Genehmigungsabfragen beschreiben Aktionen und Adressen, nie Formularwerte.
- Code Tidy ist ein installierbares Built-in, wie Office: Einstellungen → Built-in installiert und schaltet es um, und der Skill `code-tidy` steuert das Tool `tidy`. Der Scan erkennt die Sprachen eines Projekts und löst jeden Formatter oder Linter aus der Projektkonfiguration, dann aus projektlokalen Binärdateien, PATH oder einem per sha256 verifizierten verwalteten Download (ask, auto oder never) auf. Er führt Biome, ruff, clang-format, shfmt, shellcheck, StyLua, gofumpt, dprint, Air und Mago aus, dazu rustfmt, gofmt und PSScriptAnalyzer der Toolchain, und wendet strukturelle Pakete (Entfernen von Verlaufskommentaren, `debugger`, leerer catch, TODO-Markierungen) in 31 Sprachen an. `fix` ist ein Probelauf, sofern apply nicht gesetzt ist, und Schreibvorgänge laufen über dieselbe Pipeline wie andere Bearbeitungen. Engine-Lizenzen werden mit dem Tool ausgeliefert.
- `code_graph`-Aufrufer und -Aufgerufene stammen aus geparsten Aufrufstellen, nicht aus Textsuche; aufrufförmige Referenzen nutzen ebenfalls diese Stellen. Eine ältere Graph-Binärdatei, die sie nicht ausgeben kann, scheitert mit einem Hinweis zum Neubau statt mit einer leeren Antwort. Outline-Zeilen verwenden ein einheitliches Vokabular für Arten, markieren Exporte, zeigen Signaturen und verschachteln Member unter ihrem Elternelement. `find_symbol` bevorzugt eine Implementierungsdatei gegenüber einer begleitenden `.d.ts` und meldet, wenn die Deklaration außerhalb der angefragten Dateien liegt. Bezeichner-Tokens stammen aus dem Parse-Baum, sodass ein Name, der nur in einem Kommentar vorkommt, nicht mehr als Referenz zählt. Solidity, Haskell und HCL kommen mit Import-Kanten zur Extraktionsmenge hinzu (24 Extraktionssprachen, 31 geparst). Aufrufstellendaten liegen in einem Sidecar-Cache, sodass der Haupt-Graph-Cache gleich groß bleibt.
- Die native Graph-Binärdatei bettet tree-sitter 0.27 und ast-grep 0.45.3 ein, ergänzt die Modi `--scan`, `--langs` und `--outline` und extrahiert Symbole, Importe und Bezeichner-Tokens aus YAML-Regeln.
- Die Graph-Fallback-Outline des Desktop-Editors parst die neuen Symbolzeilen zu einer verschachtelten Outline mit Art-Symbolen.
- Strukturfragen (Exporte, Signaturen, Member, Aufrufer, Importeure) gehen an `code_graph`, bevor `read` oder `grep` zum Zug kommen; die Formulierung zur Parallelität im Tool-Workflow ist eine einzige Regel.
- Die Memory-Wartung befördert Unterhaltungszusammenfassungen nicht mehr zu dauerhaften Anweisungen: Es gibt keinen dritten Zyklus. Zyklus 2 prüft den Suchverlauf auf Duplikate und Herkunft, ohne Zusammenfassungen umzuschreiben. Das dauerhafte Gedächtnis bleibt vom Nutzer über `memory` kuratiert; `recall` durchsucht standardmäßig den gesamten Verlauf, einschließlich zuvor archivierter Zeilen.
- Die Antigravity-Gemini-Nutzung zeigt gemeinsame 5-Stunden- und Wochenfenster aus der Kontingentübersicht des Kontos statt Katalogzähler pro Modell, und Anfragen nutzen den täglichen Kanal ohne automatisches Host-Failover.
- Der Agenten-Bereich klappt nur Zeilen auf, die Sie öffnen, zeigt bei Lead die Anzahl der Nachfahren und sagt „Waiting for agents“, solange Nachfahren noch arbeiten, statt das Elternelement als untätig oder abgeschlossen zu behandeln.
- Das Eingabefeld bietet eine kleine Slash-Befehls-Palette für häufige Befehle (`/new`, `/model`, `/compact`, `/context`, `/goal`, `/inherit`, `/fast`); die vollständige Registry läuft weiterhin, wenn direkt getippt.
- Dateierwähnungen in der Unterhaltung bleiben reiner Text, bis der Pfad im zugehörigen Projekt bestätigt ist; Ordner und Dokumente öffnen sich weiterhin im Betriebssystem, und Editor-Öffnungen übergeben ein Zugriffstoken.
- Die Nutzungsübersicht in der Seitenleiste richtet Anbieterbezeichnungen, Anzeigen, Prozentwerte und Rücksetzzeiten an einem Raster aus; der Modellkatalog behält sieben zuletzt verwendete.
- Eine neue Sitzung wartet, bis ausstehende Einstellungsspeicherungen abgeschlossen sind, und MCP-Tools, die den aktuellen Katalog verlassen haben, werden nicht mitten im Durchlauf aufgerufen.

## v0.9.167 - 2026-09-15

- Der Sitzungsstart meldet, welche gängigen Shell-Tools vorhanden sind („Shell tools at startup“), gemessen in der Login-Shell unter POSIX und im Prozess-PATH unter Windows, sodass ein Modell nicht mehr `python` gegen `python3` rät oder `file` aufruft, wo es fehlt; eine unbekannte Antwort wird nicht dargestellt.
- `read` stellt überlappende Fenster einer Datei einmal dar, meldet ungelesene Bearbeitungsbereiche nicht mehr als bereits geliefert und erbt nach einer Dateiänderung nie eine veraltete Markierung „gesamter Body geliefert“; Array-Lesevorgänge beachten ihre No-Stub-Option, und die Beschreibung nennt die tatsächlichen Ausgabe-Obergrenzen.
- `git` führt mit `&&` verkettete Befehle als geordnetes Array (bis zu 10) aus, statt sie abzulehnen, und erkennt Bare-Repositorys.
- Der Lese-Cache der Sitzung beachtet die Tool-Allowlist, erkennt reine `ctime`-Änderungen, speichert nie einen Body, der vor einer Änderung mitten im Lesen erfasst wurde, hält öffentliche und Legacy-Offset-Hinweise getrennt und deckt öffentliche Array-Lesevorgänge ab.
- `web_search`-Arrays kennzeichnen teilweise und vollständige Fehlschläge weiterhin als Fehler.
- Regeln und eingebaute Tool-Beschreibungen sind bei gleichem Verhalten kürzer: Die `shell`-Beschreibung trägt die Zuordnung Befehl→Tool und verbietet Tool-Namen als Shell-Befehle; die Hinweise zu `timeout_ms` decken Wegwerfprüfungen ab; Lead-Hinweise, die nur mit dem Tool `agent` gelten, entfallen in Workflows ohne Delegation; die Regeln verlangen jede unabhängige Aktion, die die aktuelle Evidenz erfordert, in einer Antwort, das direkte Patchen aus entscheidender Evidenz, ein Muster vor der Parsing-Logik und begrenzte Ausschnitte für große oder binäre Daten.
- Die Desktop-Runtime wurde mit der aktuellen Arbeit am Browser- und Computer-Harness synchronisiert, und die Tool-Vertragstests wurden entsprechend gehärtet.

## v0.9.166 - 2026-09-14

- Studio erkennt das ausgewählte ChatGPT-Konto nach der Anbieteranmeldung und Kontowechseln, über denselben Zugangsdatenpfad wie der Chat, ohne auf die Zugangsdaten eines anderen Kontos zurückzufallen.

## v0.9.165 - 2026-09-14

- Das Source-Control-Dock hält sein Zeilenfenster an die Live-Liste gebunden: Ein neu aufgebautes Dock (Tab-Wechsel, Erstlauf-Oberfläche zur Liste) scrollt nicht mehr in leere Zeilen.
- macOS-Release-Assets werden auf beiden Architekturen über das Skript „Löschen, dann erneut versuchen“ hochgeladen, sodass ein Wiederherstellungslauf nicht mehr an einem Asset scheitert, das im verborgenen Entwurf bereits existiert.
- Release-Gate: Jede Lane läuft auf den gehosteten Runnern grün. Linux installiert NanumGothic für Hangul-PDFs und das aktuelle LibreOffice für gerenderte Reviews; die Windows-Cursor-Prüfung legt ihre Bewegungspräferenz fest; Testerwartungen folgen den ausgelieferten Verträgen.

## v0.9.164 - 2026-09-14

- Die gemeinsamen Regeln, die Lead-Regeln und die eingebauten Tool-Beschreibungen wurden bei gleichem Verhalten auf weniger Tokens verdichtet; die `shell`-Beschreibung behält nur ihre Rolle, die Abgrenzung zu den dedizierten Datei-/Such-/Git-Tools und den Vertrag für Hintergrund-Tasks.
- Headless-Läufe (`mixdog exec`) geben an, dass während des Laufs kein Nutzer eingreift: Die Anfrage gilt als genehmigt und wird bis zum Ende ausgeführt, bevor berichtet wird, statt anzuhalten, um eine Frage zu stellen, die niemand beantworten kann.
- In die Shell getipptes `apply_patch` wird nicht mehr zur Patch-Engine umgeleitet; das Modell ruft `apply_patch`/`edit` direkt auf.
- Ein gestopptes Goal wird wie ein abgeschlossenes zurückgezogen: Die nächste Eingabe des Nutzers archiviert es, und das Bestätigen eines Stopps archiviert es sofort.
- Die Nutzungsstatistik ordnet gemessene Tokens und Kosten pro Anfrage im Buch zu, und der Desktop-Nutzungs-Explorer zeigt die resultierende Aufschlüsselung.
- Korrekturen am Wire-Format des Cursor-Anbieters.

## v0.9.163 - 2026-09-10

- Überarbeitung der UI-Lokalisierung, der Auswahl der Startsprache, der nativen Menüs und der übersetzten Formatierung; der Web-Sprach-Bootstrap bleibt über Updates hinweg aktuell.
- Härtung der Eingabe-Eigentümerschaft und der reinen Beobachtungsprüfungen von Computer Use, Bestätigung von Electron-Textzielen vor dem Tippen und Verbesserungen bei Cursor- und Sitzungsbehandlung.
- Verbesserung der nativen Dateisuche und der bereichsweisen Lesevorgänge sowie Verhinderung, dass ungültig gewordene oder abgebrochene laufende Berechnungen den Ergebnis-Cache wieder füllen.
- Enthält Such-Benchmarks, Regressionsabdeckung, Lokalisierungsaudits sowie generierte Projekt- und Dokumentergebnisse.

## v0.9.162 - 2026-09-09

- Der Dialog „Ziel festlegen“ öffnet sich zentriert in dem Bereich, dessen Eingabefeld ihn ausgelöst hat, und dunkelt nur diesen Bereich ab; benachbarte Bereiche bleiben sichtbar und nutzbar, und die Titelleiste wird nicht mehr abgedunkelt. Außerhalb eines Bereichs fällt er auf die Fensterebene zurück.
- Ein fokussierter Bereich verdeckt den Teilungsgriff an seinem eigenen Rand nicht mehr: Ein Browserbereich (oder jeder fokussierte Bereich) lässt sich wieder an seiner linken/oberen Grenze in der Größe ändern.
- Web Fetch meldet eine Stufe, die an der Gesamtfrist abläuft, als `FETCH_TIMEOUT` statt als `STAGE_TIMEOUT`.
- Computer Use nutzt für unterstützte semantische Eingaben standardmäßig die Hintergrundzustellung; `foreground_unavailable` bittet den Nutzer jetzt, das Zielfenster zu aktivieren, statt einen Vordergrundsperre-Fehler zu beschreiben.
- Der Release-Lauf von v0.9.162 stoppte am Test-Gate und lieferte nichts aus; seine nachstehenden Notizen werden mit diesem Release ausgeliefert.

- Mixdog steht jetzt unter der Apache-2.0-Lizenz statt unter MIT. Komponenten von Drittanbietern behalten ihre bestehenden Lizenzen und Hinweise zur Namensnennung.

- Browser Use und Computer Use fragen einmal pro Sitzung vor ihrem ersten Live-Aufruf nach. Der erste `browser`-/`browser_devtools`- oder `computer`-Aufruf eines Modells in einer Sitzung läuft über die Tool-Genehmigungsabfrage mit der Aktion, die es ausführen will; Zulassen gilt für den Rest der Sitzung, Ablehnen gibt dem Modell den Grund samt der Anweisung zurück, es nicht erneut zu versuchen, und ein Neustart fragt erneut. Sitzungen ohne Genehmigungsoberfläche (headless, Agent-eigen) werden nicht gesperrt. `setup set_first_use_approval name:browser|computer enabled:false` schaltet das pro Fähigkeit ab, und `MIXDOG_BRIDGE_FIRST_USE_APPROVAL` überschreibt es pro Prozess.

- Browser Use fasst zwei Gesten mit benachbarten zusammen. Eine Checkbox oder ein Radiobutton wird mit `fill` und `checked` statt `text` gesetzt – für ein Steuerelement, ein `fields`-Element oder einen `sequence`-Schritt –, sodass die separate Aktion `check` entfällt; und `forward` entfällt, da der frühere Snapshot bereits die URL für `navigate` zeigte, während `back` eine Geste bleibt. `locate` und `extract` bleiben: Ersteres ist eine visuelle (Pixel-)Suche ohne semantisches Äquivalent, Letzteres liest Zeilen über Frames und offene Shadow Roots hinweg, die `evaluate` nicht erreicht.

- `capture` von Computer Use verliert seine Stellschrauben `quality`, `maxWidth` und `max_ocr_words`: Es gelten die abgestimmten Vorgaben des Hosts (JPEG-Qualität, Verkleinerungsbreite und eine OCR-Wortgrenze, die das Elementbudget ohnehin begrenzt), und unlesbare Details sind ein `zoom` statt einer erneuten Kodierung. Die Elementfilter (`query`, `role`, `visible_only`, `include_noninteractive`, `continuation`) und die Verschiebungsgeometrie von `window` sagen jetzt, was sie tun, statt unerklärt im Schema mitzureisen.

- Browser Use und Computer Use geben ihre Sprosse auf der Tool-Leiter dort an, wo das Modell entscheidet. Die `browser`-Beschreibung beginnt mit „last resort: prefer web_fetch, an MCP tool, or a CLI in shell“, `computer` mit „last resort after an MCP tool, shell/CLI, and Browser Use; never a stand-in for a page action browser refused“, und die gemeinsamen Regeln sowie beide Skills tragen dieselbe Leiter, sodass ein Dienst mit API oder CLI darüber statt über einen Bildschirm erreicht wird. Keine der Beschreibungen wuchs: Die Leiter ersetzte Formulierungen, die die Skills bereits besaßen.

- Browser Use besteht aus zwei Tools. `browser` behält die alltägliche Seitenarbeit – navigate, snapshot, read, click, fill, Formulare, Dialoge, Tabs, Downloads, Lesen von Konsole und Netzwerk –, während die Entwicklersteuerungen `emulate`, `cookies`, `storage`, `intercept`, `init_script` und `performance` in das zurückgestellte Tool `browser_devtools` wandern, das dieselben Seiten und Anmeldungen bedient und sein Schema beim ersten Aufruf lädt. Das Alltagsschema verliert die 33 Felder, die nur diese Aktionen nutzten (Cookie-Attribute, Geolokalisierung, CPU-Drosselung, Intercept-Bodys, Trace-Optionen), die Feldhinweise jedes Tools nennen nur die eigenen Aktionen, und ein Aufruf, der das falsche Tool erreicht, wird mit dem Hinweis auf das aufzurufende Tool abgelehnt. Der Host, sein Aktionsregister, die Genehmigungsrichtlinie und der Integrations-Harness behalten den einen gemeinsamen Aktionsvertrag.

- Eingebaute Tool-Schemas legen nur Verträge fest. Die Beschreibungen und Feldhinweise der Tools `office`, `computer`, `media` und `setup` lassen die Methoden- und Richtliniensätze weg, die ihre Skills bereits besitzen – Batching, wann ein Snapshot oder `describe` nötig ist, das Beheben eines Audits im selben Durchlauf, die Wiederverwendung von `design.content`, Makrobehandlung, Nicht-Umordnen, Bildschirminhalte, die nie eine Aktion autorisieren, Video-Polling, das Genehmigungsverfahren zum Löschen –, was etwa 2,2 KB (office −878 B, computer −492 B, media −432 B, setup −424 B) von der Tool-Oberfläche entfernt, die in jedem Durchlauf gesendet wird. Die Skills pptx, xlsx und pdf tragen jetzt die Regeln, die nur im Schema lebten (ein Batch bekannter Operationen, `describe` nur für ein unbekanntes Feld, nicht vertrauenswürdige Dokumentinhalte), und der Skill computer-use gibt den Aufrufvertrag einmal an, statt jeden Schemasatz zu wiederholen.

- Browser Use braucht weniger Aufrufe pro Aufgabe. `click`, `fill`, `type`, `select`, `hover`, `upload` und `scroll` – sowie jedes Element von `fill.fields` und jeder `sequence`-Schritt – akzeptieren ein snapshotfreies `target` (`{role, name}`, `{name}` oder `{selector}`) statt eines `ref`: Der Host beobachtet die Seite selbst, handelt nur bei genau einem Treffer (mehrere Teilstring-Treffer werden zum einzigen wörtlichen aufgelöst), und ein mehrdeutiges Ziel scheitert mit den Kandidaten und ihren frischen Refs. `query` bei `snapshot`, `read` und `wait` gleicht durch Leerzeichen getrennte Schlüsselwörter mit OR ab (Treffer aller Schlüsselwörter stehen zuerst) und akzeptiert reguläre Ausdrücke als `/pattern/i`, und ein Filter ohne Treffer sagt, wie viele Elemente oder Zeichen er gefiltert hat. Transparente Steuerelemente oder solche mit pointer-events:none werden nicht mehr rundheraus abgelehnt: Eine versteckte Checkbox wird über ihr Label angeklickt, und die Eingabeziel-Schutzprüfung akzeptiert die Aktivierung des Labels. `fill` in einem `contenteditable`-Editor ersetzt den Inhalt als getippte Eingabe über ein Alles-auswählen, statt sein DOM zu überschreiben. Antworten vermerken „No observable change“, wenn eine Geste Dokument, URL und Steuerelementwerte unberührt ließ, `brief:true` listet nur Elemente auf, die seit der vorherigen Beobachtung neu oder geändert sind, Konsolenfehler werden einmal gemeldet, wenn sie neu sind, und eine bereits erfüllte Nachbedingung ist eine Warnung statt eines Fehlers. Snapshots markieren Dateieingaben mit `file-input`, `accept=…` und `multiple`; Ganzseiten-Screenshots verankern fixierte und Sticky-Elemente für die Aufnahme im Fluss; und Sitzungs-Cookies werden mit dem Schlüsselbund des Betriebssystems verschlüsselt gespeichert und beim Start wiederhergestellt, sodass Anmeldungen einen App-Neustart überstehen.

- Die Leisten über dem Prompt-Eingabefeld – Goal-Kapsel, Laufzeitfortschritt, Tool-Genehmigung, die Entwurfs-Kontextleiste und der Platz für die Durchlaufprüfung – leben jetzt in einem einzigen `ComposerDock`, und das Transkript wippt nicht mehr, wenn sich diese Leisten auflösen: Der Prüfplatz bleibt reserviert, solange der erste maßgebliche Worker-Lesevorgang eines Bereichs läuft, sodass ein Diff, der nach der Anzeige des Transkripts eintrifft, bestehende Geometrie füllt, statt den Viewport erneut zu verändern. Freigewordener Platz wird nie über einen Timer gehalten. Der Desktop-Host liest außerdem nicht mehr nach jedem akzeptierten Prompt eine ganze Sitzung neu (die Daemon-Log-Wiederherstellung „missing baseline“): Ein Antwort- oder Lane-Frame, der die Revision wiederholt, die die Projektion bereits hält, ist angewandter Zustand, keine gekreuzte Baseline. Ein-/Ausblend-Wechsel der Goal-Kapsel sind unter `MIXDOG_DESKTOP_PERF=1` zuordenbar.

- Eine Goal-Kapsel erscheint und verschwindet nicht mehr von selbst. Zwei Veröffentlichungspfade erzeugten das Blinken: Der 2-s-Routenpuls las den rohen Goal-Datensatz, während das Nutzereingabe-Archiv eines abgeschlossenen Goals noch geschrieben wurde, sodass die zurückgezogene Kapsel für einen Frame zurückkam; und unter Windows erschien ein Goal-Lesevorgang, der in den atomaren Dateiaustausch fiel (`EPERM`/`EACCES`/`EBUSY` oder der eigene laufende Schreibvorgang der Runtime), für diesen Frame als „kein Goal“. Routenveröffentlichungen lesen das Goal jetzt durch die Maske des Goal-Fortsetzungsarchivs, und der Goal-Speicher beantwortet solche Lesevorgänge aus dem zuletzt festgeschriebenen Datensatz.

- Browser Use hält nicht mehr für eine Genehmigung an: Der Desktop-Dialog „Einmal zulassen“, der `upload` und das gemeinsame `clear` von Cookie/localStorage schützte, entfällt, das Feld `confirm` verlässt den Browser-Tool-Vertrag, und der Skill browser-use lässt seine Genehmigungsregeln in der Unterhaltung weg. `MIXDOG_BROWSER_CONFIRM_ACTIONS` und `MIXDOG_BROWSER_DENY_ACTIONS` bleiben der einzige Weg, benannte Aktionen zu bestätigen oder abzulehnen.

- Die Lesespalte des Bereichs – Eingabefeld, Transkript und das Studio-Dock – wartet nicht mehr darauf, dass ein 1536px-Bereich breiter wird: Ab 768px hält sie 800px, bis der Bereich 1000px überschreitet, und folgt dann 80 % des Bereichs bis zur Obergrenze von 1000px bei 1250px, sodass Fenster mit 1536/1680 und 1920 mit geöffnetem Seitenpanel nicht mehr bei 800px hängen bleiben und ein Teiler, der die Stufe überquert, die Spalte nicht mehr um 200px einrasten lässt.

- Das Sitzungspanel beginnt mit zwei festen Starterzeilen, `New task` und `New Studio`, oberhalb der Sitzungsliste angeheftet. Studio verlässt damit die Aktivitätsleiste: Sein reiner Starter-Eintrag in der Leiste und die Starter-Ausnahmen im Seitenansichtslayout, im Pane-Dock und in den Dock-Umschaltern entfallen, und ein gespeichertes Leistenlayout verwirft beim Laden die ID `studio`.

- Das Ziel „Workflows“ der Aktivitätsleiste geht im Projekte-Panel auf: Eine Werkzeugleiste `Project | Workflow` – der Abschnittsschalter des Erweiterungs-Panels, jetzt als eine gemeinsame Komponente `SidebarSectionToolbar` geteilt – wechselt zwischen der Projektliste und den Workflow-Paketen, Standard-Agenten und Agentendefinitionen; das `+` in der Kopfzeile folgt dem Tab „Project“; `/workflow` und `/websearch` öffnen den Tab „Workflow“; und ein gespeichertes Leistenlayout verwirft beim Laden die ausgemusterte Ansicht `workflows`.

- Das Kit des Skills pptx erhält ein Designvokabular nach Art tokenbasierter Designsysteme: `palette()` leitet drei Linienstärken (`lineSubtle`, `line`, `lineStrong`) und vier Zustandsfarben (`T.state.positive | warning | critical | informative`, je als `solid` / `weak` / `text`, kontrastgarantiert und unter dem gesättigten Band des Reviewers gehalten, sodass eine Urteilsspalte nie `accent_hue_overuse` auslöst) ab; jeder Abstand liegt auf einer Abstandsleiter (`SPACE`), benannt nach Beziehung (`GAP.bind` / `within` / `between`, `GUTTER`, `PAD`, `M`); jede Textrolle trägt einen festen Zeilenabstand; die wiederkehrenden Träger (Badge, Callout, Chevron-Reihe, Kennzahl, Tabelle) lesen ihre Anatomie aus `SPEC` mit `tone`-Varianten, einer `stat`-Skalenstufe und einem Helfer `statBand()`; Symbole werden vier Größenbändern zugeordnet; und eine neue `references/writing.md` legt Regeln für Satz, Register, Zahl, Datum, Geld, Einheit und Übersetzungsspielraum fest, verlinkt aus den Skills docx und xlsx. Jeder Spec-Träger signiert seine Form, und der Kompositionsbeleg liest die Signaturen zurück (`slides[].specs`, `deck.specs`: Anzahl, Folien, Varianten, Anatomien), sodass ein Träger, dessen Schriftgröße oder Schnitt zwischen Folien abgewichen ist, als zweite Anatomie erscheint.

- Die Office-Designtokens leiten dieselben vier Zustandsfarben ab (`positive`, `warning`, `critical`, `informative`, jeweils mit einem `Weak`-Feld und einer `Text`-Stufe, kontrastgeprüft gegen Leinwand, helles Panel und Feld); die Entscheidungs-Gates von docx und xlsx zeichnen Release und Stop auf den Zuständen positive und critical statt mit einer literalen Tönung und dem zweiten Akzent, und das `calloutTone` eines `compose_document`-Abschnitts legt seinen Callout auf einen Zustand. Der Druckbereich eines `compose_sheet`-Dashboards folgt jetzt dem Entscheidungspanel, sodass ein Stop-Gate in einer Spalte jenseits der Leinwand nicht mehr von der gerenderten und exportierten Seite abgeschnitten wird.

## v0.9.161 - 2026-09-06

- Office-Audits messen Arial, Helvetica, Times New Roman, Courier New, Calibri, Cambria und Georgia in ihren metrikkompatiblen offenen Schnitten (Liberation, Arimo/Tinos/Cousine, Carlito, Caladea, Gelasio), wo das Original nicht installiert ist, statt die Schrift als nicht verfügbar zu melden und die Passung zu approximieren – ein Linux-Rechner mit den Liberation-Schnitten auditiert eine Präsentation jetzt wie Windows. Das Root-Paket erhält die Lanes `test:slow` und `test:live`, und die CI-Runtime-Lanes installieren die Liberation-Schnitte.

- Commits der Quellcodeverwaltung nehmen eine von Hand getippte Zusammenfassung plus eine optionale Beschreibung entgegen: Commit-Nachrichten-Vorlagen, Formatprüfungen, Autovervollständigung und KI-Generierung verlassen die Git-&-GitHub-Karte und das Commit-Formular, und die Legacy-Einstellungen `desktop.git` werden weder gelesen noch geschrieben.

- Computer Use verliert den einstellungsseitigen Autorisierungseditor (Fenster- und Aktionssperre, Ablauf): Es bleibt standardmäßig uneingeschränkt, mit den dauerhaften Schutzvorrichtungen – Eingabeschutz, Umgang mit Erhöhung, Nutzerübernahme, Umgebungsschutz –, und eine gespeicherte Autorisierungsdatei kann nicht mehr zu einer Aussperrung ablaufen. Prozessinterne Einschränkung bleibt für einen einbettenden Host über `MIXDOG_COMPUTER_POLICY_FILE` und `host.updateAuthorization` erhalten, nichts wird persistiert, und der Export der Fehlerdiagnose bleibt. Das Tool erhält `wait_for_user`: Übernimmt der Nutzer die Kontrolle, wartet das Modell ein begrenztes Intervall und erfasst danach frischen Zustand, statt Berechtigungen zu erraten.

- Jede Karte unter Erweiterungen und Built-in öffnet denselben Detaildialog – Identitätsplatte und Titel, Abschnitte in einem Rhythmus, eine Fußleiste mit der destruktiven Aktion links und ein einheitlicher Aktionsschaltflächenstil –, und die Hinzufügen-/Bearbeiten-Dialoge der Projekte schließen sich an. Die Karte Git & GitHub trägt das GitHub-Konto (gh-Anmeldung per Gerätecode); die Karte Lokaler Anbieter listet installierte Modelle mit Größe, Kontext und Laufzustand, einen Abschnitt „Modell laden“ für das Entladen im Leerlauf und Live-Fakten (Runtime-Build, GPU, freier Speicher, Server), während Reparatur und Verifizierung über den Skill local-provider chatgesteuert bleiben. Status-/Plattformfakten verlassen die Dialoge, weil das Kopfsteuerelement und das Listen-Badge sie bereits nennen. Die Erweiterungs-Stylesheets werden in `extension-list.css`, `extension-dialog.css`, `extension-editors.css` und `rail-controls.css` aufgeteilt.

- Goal: Das Fortsetzen eines pausierten Goals und der Start seiner genehmigten Aufgabe sind ein dauerhafter Schreibvorgang – `resume` akzeptiert Aufgabenaktualisierungen und -ergänzungen, das Markieren einer Aufgabe als `in_progress` setzt das Goal fort, und reine Buchführung gewährt nie eine Genehmigung. Der Zustand eines pausierten Goals erreicht das Modell, wenn die Anfrage vorbereitet wird, nach der Hydratisierung, statt als einmalige Erinnerung an der Antwort des Nutzers, sodass kein Durchlauf die Tatsache verlieren kann, dass ein Goal wartet.

- Smartphones synchronisieren ihre Ansichten bei der Wiederverbindung: Nach dem sicheren Handshake fragt der Browser den Desktop nach einer konsistenten Baseline seiner offenen Sitzungen (Snapshot, Sitzungsliste, Agent-Pool, Sitzungszustände), und Live-Veröffentlichungen werden zurückgehalten, bis sie eintrifft, sodass ein wiederverbundenes Smartphone kein veraltetes Transkript mehr zeichnet und das Ende eines Durchlaufs nicht verpasst. Das an Smartphones übergebene Transkript lässt Provider-Replay-Material in Deltas und Baselines gleichermaßen weg.

- Das Anlegen neuer Aufgaben übersteht eine unterbrochene Remote-Verbindung: Jede Anfrage trägt einen dauerhaften Beleg, sodass ein erneuter Versuch nach Zeitüberschreitung oder Wiederverbindung bei derselben reservierten Sitzung landet, statt ein Duplikat zu erzeugen, und der Watcher des Projektspeichers erholt sich selbstständig und gleicht den Katalog ab, solange er ausgefallen ist.

- Unterhaltungen und Tab-Leisten blenden ohne Sprung ein: Ein besuchtes Transkript erscheint, sobald seine sichtbaren Zeilen und der End-Offset über Frames hinweg übereinstimmen (begrenzt auf eine Sekunde, sodass Streaming oder eine langsame Schrift es nie verbirgt), und eine Tab-Leiste entscheidet über Überlauf anhand des Ziellayouts statt eines halb gewachsenen Tabs.

- Die Katalogaktionen des Lokalen Anbieters (`searchLocalProviderModels`, `inspectHuggingFaceModel`, `registerHuggingFaceModel`) existieren auf der Sitzungsoberfläche, auf der der Daemon sie auflöst, sodass ein über den Desktop geleiteter Setup-Aufruf nicht mehr als nicht verfügbare Sitzungsaktion scheitert.

- Die Sprachkataloge der Desktop-Oberfläche sind wieder im Gleichschritt mit dem Renderer: Zeichenfolgen, die die Source-Control-Ansichten und Slash-Befehle über `t()` lesen, fehlten in jedem Katalog (der Tab hieß auf Koreanisch „History“), die koreanischen Wendungen des ausgemusterten Legacy-Übersetzungspakets sind nach `ko.json` migriert, sodass dynamische Bezeichnungen („Ln 42“, „Callers of …“) wieder übersetzt werden, und die nativen Menü- und Dialogtexte werden aus denselben Katalogen generiert. Koreanisch ist vollständig; die anderen zehn Sprachen fallen für die neueren Wendungen auf Englisch zurück, bis sie übersetzt sind.

- Der Build des Browser-Importers ersetzt einen halb geschriebenen Upstream-Checkout unter TEMP, statt daran zu scheitern. Test-Harness: Renderer-Suites können Module importieren, die ein Feature-Stylesheet nachziehen (ein `.css`-Import wird unter Node zu einem leeren Modul), die Importprüfung des Daemons aus dem gebauten Artefakt läuft nach einem Build in der Live-Lane, und die Pfad-Fixtures des Einstellungsspeichers werden in der eigenen Pfadgrammatik des Hosts aufgelöst.

- Der Skill pdf und die Runtime übernehmen die Inspect-first-Disziplin der Referenz-PDF-Skills. Lesen: Ein Snapshot meldet `encrypted` und `passwordRequired` statt des eigenen Fehlers von pdf-lib, `open`/`snapshot` mit `password` lesen den Text einer gesperrten Datei für diesen Aufruf, ohne das Passwort zu behalten, jede Bearbeitung einer verschlüsselten Datei verweist auf `secure` → decrypt, Seiten tragen ihre Größe und Rotation, Lesezeichen kommen unter `outline` mit der jeweils geöffneten Seite zurück, und die Textextraktion (Office-Snapshots, Chat-Anhänge, das read-Tool) behält Zeilenenden als Zeilenumbrüche, sodass Absätze und Tabellenzeilen erhalten bleiben. Formulare: Felder legen den Typ `text|checkbox|radio|dropdown|optionlist`, `options`, `readOnly` und `multiline` offen, die ein Ausfüllen braucht; `fill_form` nennt ein unbekanntes Feld oder eine unbekannte Option zusammen mit dem Vorhandenen und meldet `filled`; `add_form_field` und `create` akzeptieren `optionlist`, `required`, `readOnly`, `maxLength` und `fontSize`; die Lint-Prüfung markiert eine zu kleine Box (`formIssues` bei create, `field_too_small` in `issues`); `preview_fields` schreibt eine Kopie, in der jedes Feld und jede vorgeschlagene Box umrandet und benannt ist, sodass ein Rendering die Platzierung vor dem Ausfüllen zeigt; ein Dropdown oder eine Liste mit koreanischen Optionen scheitert beim Erstellen nicht mehr, weil das Widget von Anfang an mit dem eingebetteten Schnitt gezeichnet wird; und ein mehrzeiliges Feld hat standardmäßig 11 pt statt der Autogröße von pdf-lib, die die erste Zeile riesig zeichnete und den Rest verwarf. Schriften: `create`, `add_text`, `watermark`, `fill_form` und OCR betten selbstständig eine installierte Unicode-Schrift ein, wenn der Text koreanisch, CJK, kyrillisch oder griechisch ist (`pdf-fonts.mjs`; `fontPath` wählt weiterhin; `detect` nennt den Schnitt als `portable.pdfUnicodeFont`). Schreiben: `create` bricht Prosa ohne Leerzeichen zeichenweise um, beachtet `\n`, bricht Tabellenzellen um und lässt Zeilen wachsen, wiederholt die Kopfzeile nach einem Seitenumbruch, nummeriert mehrseitige Ausgaben und akzeptiert `columnWidths`, Überschrift-`level`, Bild-`align`, `orientation`, `footer` und weitere Seitengrößen. Bearbeiten: `merge_pdf` nimmt `sources:[path | { path, pages, title }]`, `index` und `bookmarks:true`; `add_bookmark` schreibt einen Outline-Eintrag; `extract_pages` schreibt nach `output` und `split_pages` eine nummerierte Datei pro Seite oder pro `every` Seiten, ohne das Sitzungsdokument anzutasten; `extract_attachment` bildet eingebettete Dateien verlustfrei ab; `rotate_pages` addiert zur aktuellen Rotation; `delete_pages` behält eine Seite; `compress` meldet `bytesBefore`/`bytesAfter`; `add_text` nimmt `align:'center'|'right'` und nummeriert eine vorhandene Datei über `{page}`/`{pages}`; `highlight` markiert jeden Treffer von `find` (oder eine Box; `wholeWord`, `regex` und `first` grenzen ein) mit einer Multiply-Blend-Markierung, die den Text lesbar lässt; `add_link` legt einen unsichtbaren Link über einen Treffer, der eine URL oder eine andere Seite öffnet, oder lässt mit `urls:true` jede http(s)-Adresse im Text sich selbst öffnen; `stamp_image` passt sich innerhalb der Ränder ein, sofern keine Größe angegeben ist; `issues` meldet eine gescannte Seite nicht mehr doppelt und benennt aktive Inhalte (`active_content`: JavaScript, Launch, Aktionen beim Öffnen, Links zu Dateien oder anderen Nicht-Web-Schemata), ohne ihnen zu folgen. Analyse: `pdf-layout` mit `query` liefert nur die Treffer mit ihren Boxen; seine Textboxen folgen dem Lauf auf gedrehten Seiten und bei diagonalem Text, und es und der Snapshot melden `origin`, wenn eine Seitenbox nicht bei 0,0 beginnt. Markierungen durch `find` kehren die Anzeigetransformation um, um sowohl Ursprungsversätze als auch Seitenrotationen von 90/180/270 Grad zu handhaben, ohne das Dokument neu auszurichten; `first:true` bewahrt die Dokumentzeilenreihenfolge bei jeder Rotation. Das Layout listet die Links jeder Seite (`url` oder die Zielseite `page`) und ergänzt die Linien (`lines`) und `boxes` jeder Seite (kleine Quadrate mit der Markierung `checkbox`), was das Ausfüllen eines Formulars ohne Felder braucht; `pdf-tables` liest eine umrandete Tabelle aus ihren Zellrechtecken (`source:'ruled'`, umbrochene Zellen intakt) vor dem Raten der Textausrichtung (`source:'alignment'`) und schreibt pro Tabelle eine CSV, wenn `output:<dir>` angegeben ist, wie `pdf-images` PNG-Dateien schreibt und meldet, wo jedes Bild auf der Seite sitzt; OCR passt jedes unsichtbare Wort in seine Box ein, sodass die Textebene einzelne Leerzeichen behält. Seitenvorschauen (`render`, `qa`, `finalize`) geben pdf.js seine mitgelieferten Standardschriften, sodass eine in Helvetica oder Times gesetzte Seite nicht mehr mit Buchstabenabstand gerendert wird. Der Adapter ist in `pdf-writer`, `pdf-forms`, `pdf-draw` und `pdf-fonts` aufgeteilt, und der Skill wurde als inspect → create → edit → secure → verify neu geschrieben, mit der qpdf-Voraussetzung (PATH oder `MIXDOG_QPDF_PATH`), dem Vorbehalt zu Berechtigungsbits und der Grenze für Text an Ort und Stelle.

- Der Skill xlsx und die Runtime übernehmen die Modellierungsdisziplin, die ein Leser von einer Tabellenkalkulation erwartet: Ein backend-neutrales Formel-Audit (geteilt von portablem `issues` und der Qualitätsprüfung) meldet für jede Arbeitsmappe einen nicht in Anführungszeichen gesetzten Blattverweis mit mehreren Wörtern, eine Verknüpfung zu einer externen Arbeitsmappe, einen als Ganzzahl gespeicherten Prozentwert, ein Jahr mit Tausendertrennzeichen und eine als Text gespeicherte Zahl (dazu als Information ein langes Blatt mit nicht fixierter Kopfzeile und eine Tabellenspalte mit Zahlen unter Standard), und unter `auditProfile:'financial-model'` einen Inline-Satz in einer Formel, eine ungeschützte Division, eine einzelne Formel, die das Zeilen- oder Spaltenmuster bricht, einen einzelnen Verweis über die befüllte Ausdehnung des Blatts hinaus (der Off-by-one, der sauber neu berechnet), eine Hartkodierung in einer Formelzeile und Eingaben, die von Formeln nicht zu unterscheiden sind, außerdem eine Eingabe, die eine Formel liest und die keine Quellennotiz trägt, und einen Abgleich auf dem Prüfblatt, der FALSE ergibt – auf beiden Backends, da das `issues` von Excel das gemeinsame Audit jetzt in die eigenen Befunde des Hosts einfließen lässt. Snapshots legen Zahlenformat, Schrift, Farbe und Füllung jeder formatierten Zelle offen (die BGR-Ganzzahlen von Excel werden auf dieselbe RRGGBB-Form normalisiert), Legacy-Notizen pro Zelle und pro Blatt, Excel-Tabellen pro Blatt (Datensätze darin sind Daten, die die Tabelle belegt, sodass das Audit nur bei Annahmen außerhalb eine Notiz verlangt), verbundene Bereiche und fixierte Bereiche in der Form von Excel, Wahrheitswerte als Wahrheitswerte, den `defaultStyle` der Arbeitsmappe und eine Zusammenfassung `document.conventions` (Standardschrift, verwendete Schriften, Zahlenformate pro Spalte, Eingabemarkierungen, Beispieleingaben), sodass eine Bearbeitung den eigenen Konventionen der Datei folgen kann; `set_formula` setzt die mehrwortigen Blattnamen, die die Arbeitsmappe enthält, in Anführungszeichen (und auf beiden Backends jeden mehrwortigen Namen vor `!` und einem Verweis) und meldet die `normalizedFormula`, die LibreOffice-Neuberechnung liefert einen `status` mit `totalErrors`, eine `errorSummary` nach Fehlertyp und Zelle sowie die `unparsedFormulas`, die LibreOffice in Kleinbuchstaben zurückgeschrieben hat, und `finalize` weist eine Arbeitsmappe zurück, bei deren Neuberechnung ein Fehler gefunden wurde, selbst wenn die Prüfung übersprungen wurde. Der Skill schreibt seine Regeln um null Formelfehler, Formeln statt eingefügter Ergebnisse, wörtliche Vorgaben, dokumentierte Annahmen, die Ausfüll-Legende und das Anpassen an die Konventionen einer bestehenden Datei neu, mit `references/model-conventions.md` für Farben, Zahlenformate, Struktur, das Prüfblatt und Quellenangaben.

- Der Skill pptx beginnt mit einer Routentabelle – eine neue Präsentation ist ein `author`-Skript, eine bestehende `open` → `snapshot` → `batch`, und Lesen ist ein seitenweiser `snapshot` oder der Quellextraktor – und löst seine Skriptpfade über `${MIXDOG_SKILL_DIR}` auf, sodass die Seiten-QC, der unabhängige Reviewer und `source-extract.mjs` (in den Skill verschoben, mit Test) aus jedem Projekt laufen. Der Bearbeitungsabschnitt nennt die Fallstricke, die die Runtime tatsächlich hat: Eine duplizierte Folie teilt sich ihren Diagramm-Part mit ihrer Quelle, Vorlagendekoration bleibt dort, wo die Zeilenzahl des Platzhalters sie hingesetzt hat, und ein Skript, das sein eigenes `pres` deklariert, erbt die 10 × 5,625-Zoll-Leinwand von pptxgenjs. Die Skills docx, xlsx und pdf ergänzen die Auslöser, die Nutzer tatsächlich schreiben („Word“, „Excel“, „PDF 읽어“, „PDF 만들어“), und der Skill docx sagt, wie ein Snapshot einen Zeilenumbruch zeigt.

- Die portable PowerPoint-Bearbeitung löst das Beziehungsziel eines Diagramms so auf, wie es das Paket tut: pptxgenjs schreibt es als absoluten Part-Namen (`/ppt/charts/chart1.xml`), was `set_chart_data` und die anderen Diagrammoperationen auf einer erstellten Präsentation früher als fehlenden Part meldeten. Portable Snapshots behalten Zeilenumbrüche und Absatzenden jetzt als Zeilenumbrüche – Form- und Notiztext einer Präsentation sowie Absatz-, Zellen-, Kommentar-, Revisions-, Notiz- und Inhaltssteuerelement-Text eines Word-Dokuments – statt „4주차“ und „잔존율“ aneinanderzureihen.

- Tab-Leisten der Bereiche animieren Hinzufügen und Schließen im gemeinsamen Animationstakt der Benutzeroberfläche: Ein neuer Tab wächst aus dem Nichts, während seine Nachbarn schrumpfen, sodass die Reihe die Leiste nie überläuft und zurückgleitet, und ein geschlossener Tab klappt an Ort und Stelle zusammen, während die übrigen in seinen Platz gleiten, statt zu springen. Ein zu seiner Sitzung beförderter Entwurf wird weiterhin sofort getauscht, und die Leiste verwirft ihren ungenutzten Breiten-Haltezustand.

- Das Office-Authoring erhält drei Strukturen für die Ausgabequalität: `author` und `batch` liefern ein gemessenes `audit` (Passung, Grenzen, Kontrast, Abstand, Paket) mit Zählungen pro Folie und einem Auftrag zur Behebung im selben Durchlauf, der seine Runden zählt; `author` weigert sich, eine Präsentation abzulegen, deren Zahlen keine Tatsache dahinter haben (`facts_gate`), es sei denn, das Briefing deklariert `facts: sample`, was einen Hinweis auf illustrative Zahlen durch qa und finalize trägt; und der Skill pptx liefert `scripts/qc-pages.mjs`, einen Fixer pro Seite, der pro Folie eine frische Sitzung nur mit dem office-Tool laufen lässt und deren Arbeitskopie nur übernimmt, wenn die gemessenen Mängel der Seite nicht gewachsen sind und keine andere Folie sich geändert hat.

- Skills teilen ihre Listenzeile in eine einsätzige Beschreibung und einen `when_to_use`-Auslöser; die Skill-Liste des Modells zeigt `description — trigger`, bei 250 Zeichen gekappt, der Skill-Editor erhält ein separates Feld „Auslöser“, der Validator von skill-creator warnt, wenn eine Listenzeile gekürzt wird, und jeder eingebaute Skill wurde in die neue Form umgeschrieben.

- Die Goal-Insel der Sitzung richtet ihre Aufgabenliste an der eingeklappten Kopfzeile aus, trennt Zeilen mit Haarlinien und klappt bei einem Klick außerhalb oder Escape zusammen.

- Die Smartphone-Oberfläche folgt dem Desktop-Chrome: Die Kontextanzeige sitzt neben dem Modellauslöser des Eingabefelds, die Symbole der Werkzeugleiste gehören zur lucide-Familie, und das rechte Sheet öffnet sich als eine Dock-Einheit, deren Kopfzeile dieselben Ansichtsumschalter trägt wie die Desktop-Leiste.

- Eingebaute Skills werden aus einer gebündelten Skill-Quelle ausgeliefert, und die Office-Anleitungen werden zu den Skills pptx, docx, xlsx und pdf, die an die Funktion gebunden sind, die sie steuern. Die Einstellungen gruppieren abhängige Skills, MCP-Server und Hooks unter ihrem Plugin oder eingebauten Feature.

- Office erstellt PPTX-Präsentationen aus pptxgenjs-Skripten mit Designleitfaden, Hilfskit, Layoutmenü und modellgeführter visueller QA und toleriert Abweichungen in der Reihenfolge von Präsentations- und Diagramm-Kindelementen.

- Tool-Aufrufe wandeln JSON-Text-Argumente in die deklarierte Schemaform um, einschließlich interner Registry-Schemas.

- Browser Use teilt URL-, Tab-, Partitions-, Schwärzungs- und Snapshot-Skript-Richtlinien in eigene Module auf; Computer Use verfeinert das Overlay-Modell, das Eingabe-Backend und die Sitzungskoordination.

- Desktop-Boot-Warmup, Wiederherstellung des Seiten-Docks, Zeitpunkt der Nutzungsrücksetzung, Bridge-eigene Discovery-Dateien und die Wiederherstellung des Sitzungstransports halten Kaltstarts und Wiederverbindungen reaktionsschnell. FastDirect-Deploys wärmen die installierte Runtime vor.

- Der Test-Runner trennt schnelle, langsame und Live-Stufen mit Zeitberichten; Sitzungsspeicher cachen Transkriptzusammenfassungen und Listen-Sweeps; Hilfsfunktionen für Provider-Anfragen härten die Wire-Behandlung von Anthropic, Cursor und OpenCode.

## v0.9.160 - 2026-09-02

- Die TUI installiert ihre gepatchte Ink-Runtime jetzt aus einem versionierten Release-Asset. Produktions-Builds, Frame-Harnesses und Lastsonden lösen das installierte Paket auf und bewahren dabei das eigene Cursor-, Auswahl- und Render-Verhalten.

- Der Desktop-Start zeigt jetzt nutzbare Bereichsrahmen, bevor die langsamere Hydratisierung von Katalog und Runtime abgeschlossen ist. Browser-, Terminal-, Editor- und Seiten-Dock-Oberflächen werden unabhängig wiederhergestellt, wobei fokussierte Bereitschaftssonden und zurückgestellte Host-Dienste Kaltstarts reaktionsschnell halten.

- Browser Use und Computer Use haben jetzt rollenbasierte Host-Module statt flacher Monolithen. Browser-Aktionen teilen sich explizites Routing, Gast-Lebenszyklus und Antwortverträge mit stärkerer Behandlung von Dateiauswahl und Dialogen, während Computer Use Discovery, Beobachtung, Eingabe, Sitzung, Overlay und Backend-Zuständigkeiten mit erweiterter Sicherheitsabdeckung trennt.

- Office-Runtime-Module sind nach den Rollen Core, Design, Quality, Portable, PDF, COM und Benchmark organisiert. Freiform-Komposition, referenzgesteuerte Layoutauswahl, erstellte PowerPoint-Szenen und gerenderte Absicherungsprüfungen verbessern die visuelle Qualität, ohne bearbeitbare Ausgabe oder Transaktionsgrenzen zu schwächen.

- Anthropic-OAuth-Sitzungen erfahren jetzt eine vom Anbieter verlangte Mindestversion der CLI, speichern nur sichere Aufwärts-Updates und wiederholen die abgelehnte Anfrage einmal, ohne eine explizite Versionskonfiguration zu überschreiben.

## v0.9.159 - 2026-09-01

- Die Windows-Release-Abnahme prüft jetzt das kanonische Einstellungsinventar mit 16 Einträgen statt der veralteten Anzahl vor der Navigation.

- Computer Use koordiniert jetzt Vordergrund-Ziel-Leases, erfasst nach Fensterübergängen neu, validiert begrenzte Aktionssequenzen und stellt ein Overlay für die Nutzerübernahme bereit. Pfade für Aufnahme, Tastatur, Zielauswahl und Wiederherstellung sind in fokussierte Module aufgeteilt, mit breiterer Host- und Bridge-Abdeckung.

- Browser Use erhält sitzungsbezogene Registries und dauerhafte Oberflächen pro Unterhaltung. Browser-, Diff- und Hilfsansichten können am Seiten-Dock jeder Unterhaltung angehängt bleiben, während lokale Dateilesevorgänge den ausgemusterten doppelten Ordner-Explorer-Pfad ersetzen.

- Die Komprimierung mit frischem Kontext trägt jetzt eine begrenzte Memory-Übergabe, bewahrt die Fortsetzung des aktiven Durchlaufs und den Zustand der Tool-Hülle und hält die Cache-Layouts des Anbieters über die Komprimierung hinweg stabil. Die Memory-Aufnahme projiziert das komprimierte Transkript konsistent, statt sich auf den ausgemusterten Fast-Track-Pfad zu stützen.

- Die Präsentationserstellung in Office ergänzt kreative Ausrichtung, Layout-Grammatik, semantischen visuellen Fluss, eine Review der gerenderten Ästhetik und einen Release-Qualitätswert, sodass die Ausgabe abwechslungsreicher wird und schwache Komposition früher auffällt.

- Der Aufwand für Verifizierung und Release-Infrastruktur sinkt deutlich: Der 3.500 Zeilen lange Tool-Smoke-Monolith ist jetzt in vierzehn fokussierte `node --test`-Suites unter `scripts/tool-contracts/` aufgeteilt, wobei fragile Prüfungen auf exakten Wortlaut zu Schlüsselphrasen-Verträgen gelockert wurden, die CI-Pfadauswahl hat in `scripts/release-paths.mjs` eine einzige Quelle für das Release-Gate und die Deploy-Planung, und ein Release führt die kritische Lane nicht erneut aus, wenn das Gate exakt dieselben Commits bereits verifiziert hat.

- Keine Suite kann mehr unbemerkt verrotten: Die verbleibenden Test-Monolithe (provider-toolcall, session-transport, shell-hardening) sind Suites pro Domäne unter `scripts/`, das Release-Gate führt bei jedem gegateten Push die Tool-Contract- und Kompaktierungsverträge (recall-fasttrack) aus, und ein wöchentlicher `suite-health`-Sweep führt jedes registrierte `test:*`-/`smoke:*`-Skript über einen Opt-out-Katalog aus und eröffnet bei einem Fehler ein verfolgtes Issue.

## v0.9.158 - 2026-08-31

- Der Erweiterungs-Hub bietet für Git, Memory, Browser Use, Computer Use, Office und Sprache jetzt einen einheitlichen Ablauf für Installation, Fortschritt, Aktivieren und Deaktivieren. Optionale Runtimes werden bei Bedarf vorbereitet, Office kann LibreOffice über den Paketmanager der Plattform installieren, und das Deaktivieren der Sprache bewahrt heruntergeladene Assets.
- Das Desktop-Runtime-Packaging ist kleiner und deterministischer: Optionale Feature-Nutzlasten bleiben außerhalb der Basis-App, Runtime-Code wird einmal vorbereitet, Snapshot-Deploys tolerieren gleichzeitige Bearbeitungen, und die Release-CI teilt sich einen plattformübergreifenden Runtime-Build mit expliziten Git- und Computer-Use-Gates.
- Studio bewahrt Entwürfe pro Element und macht Detailbearbeitung, Auswahl und Tastaturinteraktionen über Navigationen hinweg robust. Auch die Steuerelemente für Kontextnutzung und Sprachdiktat melden ihren aktuellen Zustand einheitlicher.
- Die OpenAI-OAuth-Route lässt das WebSocket-Prompt-Prewarming standardmäßig aus und vermeidet so eine unnötige Aufwärmanfrage, sofern es nicht ausdrücklich aktiviert wird.
- Terminal-Bench 2.1 veröffentlicht den vollständigen `k=5`-Vergleich mit Codex CLI samt rohen Harbor-Artefakten, Quell-Commit-Verifizierung, Herkunft der wiederhergestellten Kosten und reproduzierbarer Berichtserzeugung.

## v0.9.157 - 2026-08-31

- Browser Use erhält eine kleinere, zuverlässigere Host-Aufteilung über Tabs, Downloads, Interception, Berechtigungen, Snapshots, Dialogberichte und Seiten-Lebenszyklus. Der Chromium-Profilimport umfasst jetzt die Offline-Entschlüsselung von App-Bound-v20-Cookies über den gepackten nativen Importer, ohne entschlüsselte Geheimnisse dem Renderer oder Agenten preiszugeben.
- Computer Use ist in begrenzte Module für Aufnahme, Discovery, Zielauswahl, Beobachtung, Eingabe und Worker zerlegt. Fairere Ressourcenzuordnung, frischerer Zustand nach Aktionen, strengere Eingabeschutzvorrichtungen und erweiterte Wiederholungsszenarien machen lang laufende native und Chromium-Sitzungen schneller und sicherer.
- Memory wechselt zu einer kompakten E5-Embedding-Runtime mit inkrementellem Backfill (neueste zuerst), Cache-Kompression und -Aufbewahrung, koreanisch-bewusstem lexikalischem Ranking und Rückgewinnung inaktiver Worker. Das alte native Token-Addon und der schwerere Legacy-Modellpfad werden aus der ausgelieferten Runtime entfernt.
- Die Sitzungswiederherstellung erhebt das Checkpoint-Journal zur dauerhaften Wiederaufnahmegrenze und bewahrt Anbieternutzung, Komprimierungsanker, Recall-Übergabe und das Thinking-Replay von Anthropic über Unterbrechung, Wiederholung und Neustart, ohne Kontext zu duplizieren.
- Das Office-Authoring ergänzt vom Modell verfasste Kompositionspläne, eine wiederverwendbare Designbibliothek, Dokumentvorschau und breitere portable Word-, Excel- und PowerPoint-Primitive, bei Beibehaltung der strukturellen und gerenderten Absicherungsprüfungen.
- Desktop- und mobile Web-Oberflächen erhalten Remote-Browser-Use, Share-Target-Aufnahme, Push-Benachrichtigungen, umfangreichere Dokumentbearbeitung und -vorschau, ruhigere Wiederherstellung beim Start und besser vorhersehbare Service-Worker-Cache-Updates.
- Die native Suche begrenzt jetzt breite Inventar-Leases und lässt gleichzeitige find-, glob- und grep-Arbeit fair zu. Die Release-Automatisierung baut geänderte native und Sprach-Assets inkrementell neu, verifiziert gepackte Sidecars und verwendet unveränderte Plattform-Runtime-Artefakte wieder.

## v0.9.156 - 2026-08-29

- Das portable Office-Authoring erhält Diagrammrendering und Textmetriken, sodass mehr PPTX- und XLSX-Arbeit ohne Übergabe an den Office-COM-Host abgeschlossen wird.
- Die Tool-Verträge von Browser Use und Computer Use werden gemeinsam mit dem Desktop-Einstellungsspeicher, der IPC-Validierung und der Tool-Formatierung im Transkript überarbeitet.
- Das virtuelle Scrollen des Desktops folgt jetzt den Upstream-Paketen, und das Festhalten am unteren Ende des Transkripts stützt sich auf die eigene Scroll-Zurückstellung des Kerns.
- Entwicklungs-Deploys können aus einem eingefrorenen Snapshot des Arbeitsbaums laufen (`update:dev:snapshot`), wodurch eine Installation gelingt, während andere Sitzungen das Repository weiter bearbeiten, statt an der Eingabe-Fingerprint-Prüfung zu scheitern.

## v0.9.155 - 2026-08-29

- Der Import von PPTX-Folien, der Austausch von Bildern und die Erstellung von Tabellendaten laufen jetzt in der portablen Engine, sodass diese Operationen den Office-COM-Host nicht mehr benötigen.
- Das Office-Authoring erhält portable Module für Packaging, Komposition, Tabellenstil und Folienformen hinter der bestehenden Absicherungs- und Qualitätspipeline.
- Das Goal-Tracking erhält Erinnerungs- und Textextraktionsbehandlung für Fortsetzungen, und der Desktop hält Sitzungsmetadaten synchron, mit einem begrenzten Renderer-Cache-Budget für den Zustand ungelesener Sitzungen.

## v0.9.154 - 2026-08-29

- Computer-Use-Sitzungen werden auf jedem Exit-Pfad freigegeben, statt von einem unref'd Timer abzuhängen, den eine scheidende Runtime nie auslöst: Das Herunterfahren von Daemon und Worker gibt sie frei, eine schließende Sitzung gibt ihre eigene frei, inaktive Host-Worker laufen auf derselben Uhr ab wie die Fensteransprüche, die sie halten, und eine unterbrochene Client-Verbindung bricht laufende Eingaben ab, statt sie den Desktop bis zur Befehls-Zeitüberschreitung steuern zu lassen. Der Client versucht es außerdem einmal erneut gegen eine neu veröffentlichte Bridge, sodass ein Neustart der Desktop-App den nächsten Befehl nicht mehr rundheraus scheitern lässt.
- Eine abgestürzte Browser-Use-Seite erholt sich beim nächsten Befehl, statt ihn fehlschlagen zu lassen. An das tote Dokument gebundene Refs werden mit ihm verworfen, sodass die Wiederherstellung nie Koordinaten einer Seite zurückgeben kann, die nicht mehr existiert.
- Eine Komprimierung, die zwischen einem Prompt und der Anbieteranfrage läuft, hängt nicht mehr, wenn die Memory-Runtime stockt: Der Memory-Aufruf recall-fasttrack ist für jeden Aufrufer begrenzt, nicht nur für den einen Pfad, der zufällig eine Zeitüberschreitung eingebaut hatte.
- Der Parser für versteckte Einträge des Windows Explorers zerlegt die Ausgabe von attrib.exe auf jedem Host nach Windows-Pfadregeln, und die Fähigkeitsprüfung des Commit-Hooks funktioniert jetzt über Git-Versionen hinweg, die sich uneins sind, ob ein nicht nativer Hook-Name ein Flag braucht.
- Deploy baut byte-identische Plattform-Runtimes nicht mehr neu. Testquellen verlassen sowohl das veröffentlichte Paket als auch den Runtime-Cache-Schlüssel, sodass eine reine Teständerung den Cache der vorbereiteten Runtime trifft, statt einen siebenminütigen Windows-Neubau zu zahlen. Desktop-Suites laufen als parallele Gate-Jobs, einschließlich eines Windows-Zweigs, der Computer Use endlich in der CI ausführt, und die 240 Sekunden lange Git-Suite liegt nicht mehr im standardmäßigen lokalen Lauf.

## v0.9.153 - 2026-08-28

- Windows Computer Use führt jetzt eine kleinere Beobachtungsschleife im CUA-Stil aus: Kompakte Barrierefreiheit und ein einfacher Screenshot werden standardmäßig gemeinsam zurückgegeben, der Zustand nach Aktionen wird sofort aktualisiert, AX und OCR-Fallback teilen sich ein striktes Elementbudget, unbrauchbare schwarze, weiße oder nicht passende Aufnahmen geben nie einen Koordinatenrahmen aus, Mutationen machen frühere Pixelrahmen ungültig, ein neues Popup im selben Prozess wird zum deterministischen Verifizierungsziel, app-eigene Electron-Textfelder nutzen renderer-natives Einfügen im Hintergrund, die Wiederherstellung nennt eine nächste Eskalationsstufe, und gefährliche sitzungsbeendende Tasten, Shell-Nutzlasten oder Starts von Shell-/Skript-Hosts werden an der Host-Grenze blockiert. Ein Windows-Dashboard mit 23 Szenarien deckt jetzt native, Electron-, Chrome-, koreanische OCR-, Zweitdisplay-, Veraltungs-, Fokus-, Popup-, Sicherheits- und Bereinigungspfade ab.
- Beobachtungen und Durchläufe von Computer Use sind schneller, ohne die Eingabegrenze zu schwächen: leichtgewichtige Win32-Übergangs-/Frame-Snapshots, exakte Fensteraufnahme, begrenzte moderne Chromium-Barrierefreiheit, adaptives Start-Polling, Aufnahme-Ressourcenschutz und verifizierte Fokus-/Cursor-Wiederherstellung ersetzen wiederholte vollständige App-Enumeration und unbegrenzte Fallbacks. Elementgezieltes wörtliches Tippen kann in einer Aktion fokussieren und tippen, und begrenzte OCR kann in die obligatorische Aufnahme nach der Aktion einbezogen werden. Die abschließende Matrix aus 23 Szenarien × 10 Quell-Hosts erreichte 230/230 semantische Erfolge und senkte die Basis-p50/p95-Szenariolatenz um 90,55 %/94,01 %; eine separate Stressmatrix mit dichten/minimierten/veralteten Zielen bestand 40/40. Alle 30 redundanten Neuaufnahmen nach Aktionen wurden entfernt, und die Aufrufe sanken in den fünf bündelbaren Aktions-Workflows um 36,84 %. Beliebiges Bündeln von Mutationen bleibt nicht unterstützt.
- Computer Use bietet jetzt einen strikten Vertrag mit 15 Aktionen statt 28 überlappender Aktionen oder eines flachen Schemas mit optionalen Feldern. Beobachtung/Suche/Zoom nutzen `capture`, der Lebenszyklus von Fenster und Zwischenablage nutzt Operationsfelder, und ein gemeinsames `capture_after`-Objekt konfiguriert die automatische Verifizierung. Referenzorientierte Hinweise verlangen frische exakte Ziele, bevorzugen semantische Elemente und halten Browser Use getrennt. Das endgültige Schema umfasste vor den Frontier-Erweiterungen geschätzte 2.644 Tokens; der Frontier-Vertrag vor der Entfernung bestand 36/36 Erstaufruf-Modellszenarien. Der aktuelle Direct-Dispatch-Vertrag umfasst geschätzte 3.210 Tokens und 14.485 Wire-Bytes. Das schreibgeschützte `diagnose` meldet die Windows-OCR-/UIA-Bereitschaft ohne Bildschirmpixel; die begrenzte `sequence` stoppt bei einem Fehler oder Zielübergang und liefert einen abschließenden frischen Zustand; strikte Aufruf-Kardinalität verhindert parallele zielübergreifende Mutationen sowohl in der Modellführung als auch vor dem Eager-Dispatch der Runtime. Zusätzliche `computer`-Aufrufe im selben Durchlauf werden nicht ausgeführt und erhalten einen Wiederherstellungsfehler mit frischem Zustand. Die Auswahl in natürlicher Sprache bestand 4/4 sichere Fokusketten und 4/4 Übergangsgrenzen. In 10 Wiederholungen nutzte eine Fortsetzung mit zwei Aktionen 50 % weniger modellseitige Aufrufe und Aufnahmen, bei um 12,34 %/32,31 % gesunkener p50/p95-Latenz. Modellseitige Bestätigungsabfragen von Computer Use und Transaktionsgenehmigungen von Office wurden entfernt; vom Nutzer angeforderte Aktionen werden direkt ausgeführt, während blockierte Tasten-, Nutzlast- und Skript-Host-Muster harte Fehler bleiben. Die gemessene Anbieternutzung beträgt 5.150 Eingabe-Tokens und 4.026 ms p50 pro Modellaufruf. Ein Schema mit 12 Aktionen nach der Beobachtung senkte die Eingabe um 18,16 % bei 27/27 Genauigkeit, wurde aber verworfen, weil wiederholte Latenz-Ausreißer und Schemaänderungen mitten in der Schleife den Vertrag des unveränderlichen Anbieter-Präfix-Caches brechen würden. Semantische Aktionen mit deterministischen exakten Fensterübergängen melden jetzt bestätigte Verifizierung. Es bleibt kein Legacy-Aufrufform-Fallback. Nach einem Entwicklungs-Deploy bestätigte die Validierung der installierten App, dass das linke `click(ref)` semantische Aktivierung nutzt und dass ein nativer Start über Dateizuordnung sein ausgewähltes Ziel mit frischem Zustand zurückgibt; Markierungen und Koordinaten bleiben explizite Zeigeroperationen.
- Browser Use kann Chromium-Passwörter, -Cookies und -Verlauf importieren, nur maskierte Konten für den aktuellen HTTPS-Ursprung vorschlagen und ein ausgewähltes Anmeldeformular innerhalb einer isolierten CDP-Welt ausfüllen, ohne das gespeicherte Passwort dem Renderer, dem Agenten, der Diagnose oder den Protokollen preiszugeben. Utilities nutzt jetzt standardmäßig den ersten Tab auf der rechten Seite, migriert die alte Standardplatzierung, ohne benutzerdefinierte Layouts zurückzusetzen, und enthält den Browser-Einstiegspunkt.
- FastDirect erstellt jetzt Fingerprints, Staging, Backup und atomare Wiederherstellung der nativen Browser-Import-Sidecars zusammen mit `runtime.asar`, sodass inkrementelle Entwicklungsupdates die installierte App nie ohne ihren Importer zurücklassen können.
- Die Kontextnutzung der Sitzung erfasst jetzt einen kanonischen Snapshot nach der Komprimierung, der Persistenz und Neustart übersteht, bis der nächste Durchlauf ihn ungültig macht. Goal-Zustand und Komprimierungswiederherstellung bleiben über neu gestartete Dienste konsistent, statt veraltete Token-Nutzung neu zu zeichnen oder wiederaufnehmbare Arbeit zu verlieren.
- Die Office-Erstellung teilt sich jetzt ein semantisches Inhaltsmodell, strukturelle und gerenderte Absicherungsprüfungen, Prompt-Injection-Review, Checklisten-Gates und eine Polier-Pipeline über Word, Excel und PowerPoint. Steuerelemente für Seite/Ansicht von Tabellen, Auswahl nach Vorlagenkapazität, native Persistenz von Diagrammdaten und Live-Verifizierung durch Speichern und Wiederöffnen stärken Dokumente in Release-Qualität.

## v0.9.152 - 2026-08-27

- Der Goal-Modus kann jetzt ein lang laufendes Ziel über Durchläufe hinweg tragen, mit dauerhaften Abschlussbedingungen, Steuerelementen zum Pausieren und Fortsetzen, Zeitlimits, automatischer Fortsetzung, modellseitigen Verwaltungs-Tools und einer sitzungsbezogenen Desktop-Statusinsel.
- Browser Use und Windows Computer Use sind als optionale eingebaute Fähigkeiten verfügbar. Browser Use kann Seiten in der App oder im Hintergrund inspizieren und bedienen, während Computer Use UI Automation, Screenshots, Tastatur-, Zeiger-, Scroll- und Fensteraktionen mit DPI-bewusster Eingabe und Schutzvorrichtungen kombiniert.
- Die Anbieterwiederherstellung bewahrt jetzt die ursprüngliche Reihenfolge von Reasoning, Text und Tool-Aufrufen über Anthropic-, Gemini-, OpenAI- und kompatible Streams hinweg, einschließlich Wiederholungen, hängender Durchläufe, gespeicherter Sitzungen, Remote-Projektion und Komprimierung.
- Die Komprimierung beginnt eine frische Read-Cache-Epoche, nachdem sie das Transkript verändert hat, und bestehende Sitzungen synchronisieren neu verfügbare Runtime-Tools an Durchlaufgrenzen, statt einen veralteten Tool-Katalog zu behalten.
- Desktop- und mobile Navigation sind sauberer und vorhersehbarer: Mobile Neustarts beginnen mit einer einzigen „New task“, während Wiederverbindungen die aktuellen Bereiche behalten, Bereichswischgesten funktionieren über reichhaltige Inhalte und Overlays hinweg, und Seitenseiten, Erweiterungen, Markdown, Statusbezeichnungen und nachgestellte Aktionen teilen sich engere responsive Layouts.

## v0.9.151 - 2026-08-26

- Das Bearbeiten eines symbolischen Links ändert jetzt die Datei, auf die er zeigt, statt abgelehnt zu werden: patch und edit folgen dem Link in jeder Engine, schreiben atomar neben dem echten Ziel und lassen den Link selbst intakt.
- Headless- und Benchmark-Läufe hinterlassen keine temporären Datenbanken und Prozesse mehr. Jeder Lauf erhält eine isolierte Runtime-Wurzel, das Herunterfahren wartet auf den Sitzungs-Daemon, statt Erfolg vor ihm zu melden, und verwaiste Cluster werden beim Beenden bereinigt.
- Die Unterhaltungskomprimierung behält alles, was sie behalten soll. Automatische, manuelle und geleerte Komprimierung teilen sich einen Pfad, die gespeicherte Zusammenfassung steht vorn mit dem vollständigen Rohverlauf dahinter, und die jüngsten Durchläufe überleben wörtlich, statt durch eine Zeilen- oder Größenobergrenze gekürzt zu werden.
- Die Exploration liest die Originaldatei, bevor sie entscheidet, wie sie sie parst, zählt oder zusammenfasst, sodass keine Formatvermutung mehr die Antwort bestimmt.
- Desktop-Feinschliff: Angehängte Bilder öffnen sich im System-Viewer, die Kontingentzeilen des Nutzungspanels lesen sich in natürlicher Reihenfolge, und Kontext- und Routenpanels verlieren ihre übrig gebliebenen Rahmen und Fokusumrisse.
- Die Ergebnisse von Terminal-Bench 2.1 werden aus einem `k=5`-Lauf aller 89 Aufgaben neu veröffentlicht, wobei die rohen Verifizierungsartefakte jedes veröffentlichten Laufs zusammen mit den Harness- und Metrikskripten eingecheckt sind.

## v0.9.150 - 2026-08-25

- Tool-Ergebnisse bleiben überschaubar und ehrlich in Bezug auf ihre Größe: Suchausgaben und Mehrdatei-Lesevorgänge halten ein festes Budget, statt eine Antwort mit Tausenden Zeilen zu fluten, und ein Pfad, der schlicht nicht existiert – oder ein gewöhnliches Urteil über den Repository-Zustand –, kommt als Antwort zurück statt als Fehler, der den Assistenten in die Wiederherstellung schickt.
- Sitzungen tragen über einen Neustart hinweg keinen veralteten Anbieter-Fingerprint mehr, und eine neue Nachricht weckt sofort einen Durchlauf, der auf einen Hintergrund-Task wartet, sodass eine Antwort ankommt, statt hinter dem Warten zu hängen.
- Die Textauswahl im Terminal erholt sich von einem Ziehen, dessen Taste außerhalb des Fensters losgelassen wurde, und eine über den oberen oder unteren Rand hinaus gezogene Auswahl folgt dem normalen Verhalten für Zeilenanfang und Zeilenende, statt in der letzten vom Zeiger gehaltenen Spalte einzufrieren.
- Die Sprachdiktat fragt vor der Installation ihrer Runtime um Bestätigung, Tool-Karten und Diff-Frames richten sich am gemeinsamen Theme aus, und zehn Oberflächensprachen wurden aufgefrischt.

## v0.9.149 - 2026-08-24

- OpenAI-OAuth-Sitzungen sprechen standardmäßig die Wire-Form des Referenz-Clients: stabile Installations- und Thread-Identität, die leichtere Anfrageform bei aktuellen Modellen und anbieterkorrekte Behandlung eines Sockets, der mitten in der Sitzung sein Lebensdauerlimit erreicht.
- Der Sitzungsstart reserviert seine vorgewärmte Verbindung nur dann für den ersten Durchlauf, wenn der vorgewärmte Prompt noch übereinstimmt, sodass ein Durchlauf, dessen Umgebung oder Tool-Oberfläche sich geändert hat, sauber startet, statt die ganze Anfrage erneut zu senden.
- Verzeichnislisten liefern eine für das Überfliegen bemessene erste Seite statt eines Dumps, und Code-Strukturabfragen holen vollständige Symbolkörper nur dann, wenn die genaue Implementierung gebraucht wird.

## v0.9.148 - 2026-08-24

- Desktop- und mobile Unterhaltungen bewahren Entwürfe, Verlauf, Folgeverhalten, Bereichsgesten und Remote-Zustand zuverlässiger und senken gleichzeitig die Relay-Übertragung und den Aufwand beim Renderer-Deployment.
- Agentensitzungen stellen Anbieter-Streams, Komprimierung, Worker-Zustand und Tool-Ergebnisse einheitlicher wieder her, mit klareren Git-Konflikt- und Umgebungsergebnissen und genauerer Such-Telemetrie.
- Die Spracheingabe erhält einen verifizierten plattformübergreifenden Runtime-Release-Pfad, während Memory-Abruf, native Prozessbehandlung und die Vorbereitung der gepackten Runtime gehärtet werden.
- Release-Automatisierung, FastDirect-Deployment und Benchmark-Berichte verwenden unveränderte Artefakte jetzt wieder und vergleichen Modellaufrufe, Kosten und finalen Kontext mit anbieterkorrekter Abrechnung.

## v0.9.147 - 2026-08-21

- Lange OpenAI-Sitzungen halten ihre Antwortkette und die Turn-State-Anheftung jetzt über Wiederverbindungen, Elementumordnung und Komprimierung hinweg intakt, sodass der Anbieter-Präfix-Cache eine Sitzung übersteht, statt mitten in der Aufgabe neu zu starten.
- Der Sitzungsstart wärmt das Anbieter-Präfix vor und trennt Umgebungsdetails vom gemeinsamen Anweisungspräfix, was Kaltstarts und das wiederholte Hochladen identischen Kontexts verringert.
- Regeln zur Tool-Nutzung sind bei gleichen Garantien kürzer: Routing-Klauseln verschwinden jetzt mit den Tools, die sie nennen, und Shell-Ergebnisse werden von dem Runner klassifiziert, der sie erzeugt hat.
- Desktop-Tool-Karten und Ergebniszusammenfassungen sind lokalisiert, und die Kontextanzeige meldet die Schätzung nach der Komprimierung statt des verworfenen Präfixes.
- Benchmark-Läufe erhalten schnelle Routenvoreinstellungen und einen Referenzadapter für die grok-CLI, sodass Referenzzahlen aus denselben Containern und demselben Verifier stammen.

## v0.9.146 - 2026-08-21

- Mobile Web-Unterhaltungen halten Touch-Scrolling, Messung von gestreamtem Markdown, Tab-Wischgesten, kompakte Eingabesteuerelemente und responsive Overlays jetzt über native Gesten, Drehung und Layouts kleiner Bildschirme hinweg stabil.
- Sitzungen können eine vollständige Unterhaltung in das aktuell gewählte Modell mitnehmen, wenn sie in dessen Kontextgrenze passt, während Kontextnutzung und geerbte Routendetails explizit bleiben.
- Tool-Gruppen im Transkript bewahren ihre ursprünglichen Aufrufe, Argumente, Ausgaben und den Abschlusszustand für die detaillierte Inspektion, mit lokalisierten Bildvorschauen und klarerer Darstellung der Aktivität.

## v0.9.145 - 2026-08-21

- Mobile Websitzungen halten nativen Viewport-Maßstab, Kopplungswiederherstellung, Remote-Zustandsprojektion und Transkript-Scrolling jetzt über Touch-Gesten, Zeilenmessungen beim Streaming, App-Wiederherstellungen und langsame Verbindungen hinweg stabil.
- Desktop-Bereiche, Source-Control-Aktualisierungen, Tool-Aktivität, Befehlsoberflächen und Sitzungszustand erholen sich einheitlicher, bei Erhalt responsiver Layouts und klareren Feedbacks zu Laden oder Unterbrechung.
- Das Tool-Routing der Agenten wendet jetzt engere Argumentschutzprüfungen, Git-Mutationsrichtlinien, Anbieter-Präfix-Behandlung, Evidenzprojektion und Shell-Ausgabe-Wiederherstellung über die gemeinsame Runtime und die TUI hinweg an.
- Release-, Benchmark-, Lokalisierungs- und Diagnose-Tooling validieren ihre Verträge jetzt mit breiterer Regressionsabdeckung und kompakteren Runtime-Berichten.

## v0.9.144 - 2026-08-21

- Die Desktop-Interaktion folgt Tastatur- und Zeigerfokus zuverlässiger, verbessert mobile Bereichswischgesten sowie die Darstellung von Transkript/Status und meldet den Zustand von Shell-Hintergrund-Tasks mit sichererer Wiederherstellung.
- Git-Diff-Bereiche zeigen ihren eigenen Ladezustand sofort an, fassen sich überlappende Aktualisierungen zusammen und rendern Repository-Text, ohne konfigurierte externe diff- oder textconv-Befehle aufzurufen.
- Solo ist jetzt der Standard-Workflow, Regeln zur Tool-Nutzung bewahren Evidenz und bündeln Arbeit enger, und begrenzte read-/grep-Fenster verringern unnötigen Kontext, ohne die Paginierung zu verbergen.

## v0.9.143 - 2026-08-20

- Die Sitzungsausführung teilt sich jetzt einen überwachten Runtime-Worker statt eines Prozess-Shard-Pools. Hintergrund-Agenten bleiben im Prozess, Anbieter-Wartezeiten geben ihren lokalen CPU-Zulassungsslot ab, und rechnerweite Spawn-Limits und die Wiederherstellung der Runtime-Gesundheit bleiben durchgesetzt.
- Geräte-Genehmigungen für Remote erscheinen nur, solange Einstellungen → Verbindung geöffnet ist, stellen ausstehende Anfragen beim Öffnen dieses Panels wieder her und werden erst abgeschlossen, nachdem der Browser seine authentifizierte E2EE-Verbindung nachgewiesen hat.

## v0.9.142 - 2026-08-20

- Das Linux-Desktop-Packaging validiert die Zielarchitektur in dem ABI-Prebuild-Verzeichnis, das `node-pty` tatsächlich lädt, während kompilierte Windows- und macOS-Pakete ihren `build/Release`-Validierungspfad behalten.

- Installierte Web-Apps nehmen eine ausstehende Desktop-Genehmigung über Neuladungen hinweg wieder auf, während der Desktop veraltete Abfragen ersetzt, sie mit der Relay-Anfrage ablaufen lässt und jede Entscheidung erst akzeptiert, nachdem der Dienst sie bestätigt hat.
- FastDirect verwendet frische Build-Ziele, einen persistenten Produktions-Renderer-Cache, vorbereitete Runtime-Ausgaben und eine extrahierte ASAR-Shell-Vorlage wieder. Live-Relay-Deploys erstellen unabhängig Fingerprints für Renderer-/Server-Änderungen und laden nur verifizierte Renderer-Deltas hoch, bevor der atomare VPS-Austausch erfolgt.
- Inline-Code folgt der Schrift und Größe des umgebenden Textes und behält als einzige Inline-Unterscheidung die Farbe, während Fenced Code monospaced bleibt.

## v0.9.141 - 2026-08-20

- Die Desktop-Aufgabenerstellung funktioniert unter Electron 41 und Node 24: Der Agent-Shard-Router kopiert unveränderliche ESM-Exporte des Sitzungsmanagers in eine beschreibbare Fassade, bevor er seine Remote-Sitzungs-Überschreibungen installiert.

## v0.9.140 - 2026-08-20

- Studio-Löschungen greifen beim ersten Klick: Ein beendeter Lauf gibt seinen Rasterplatz frei, sobald sein Asset indiziert ist, sodass das Löschen dieses Assets den Platz nicht mehr als Phantom-Kachel „generating“ wiederbelebt. Die Galerie ist nicht mehr auf 2.000 Einträge begrenzt – ein Asset verlässt den Speicher nur durch ein explizites Löschen –, und ein Lauf, der fehlschlägt, ohne Job startet oder seinen Runtime-Snapshot verliert, meldet das jetzt, statt stillschweigend zu drehen.
- Der mobile Tab-Umschalter liest sich als Kartenraster und erhält erst dann ein Filterfeld, wenn die Liste lang genug ist, um eines zu brauchen, während das Smartphone-Chrome die Eingabe-Scheiben, die Statusinsel und die Panel-Sheets in Touch-Proportionen neu fasst und nur beim Hovern sichtbare Steuerelemente in Reichweite bringt.
- Eine installierte Web-App kann sich selbst koppeln: Sie öffnet eine geräteweitergeleitete Einstiegs-URL, bittet diesen Desktop hinter einem zweistelligen Code, der auf beiden Bildschirmen steht, um Genehmigung und erhält Kopplungsmaterial, das an ihren eigenen Wegwerfschlüssel versiegelt ist. Gekoppelte Browser registrieren jetzt, welche Push-Lanes sie lesen, sodass ein verbundenes Smartphone nicht mehr für Terminal-, Editor- und Dateiverkehr zahlt, den es nie anzeigt.
- Der Suchserver des Code-Graphen bedient Clients an gemeinsamen Pipes mit Antwortwarteschlangen pro Verbindung und clientbezogenen Anfrage-IDs und beendet sich nach einem Leerlauffenster selbst, sodass ein hart beendeter Eigentümer keine warmen Server mehr zurücklässt.
- Tool-Aufrufe überstehen Rauschen in Anbieterargumenten: Ein ausgelassener optionaler Basispfad wird zum aktuellen Projekt aufgelöst, statt den Aufruf scheitern zu lassen, Task-Argumente werden auf die gewählte Aktion eingegrenzt, und Git-Ausgaben behalten ihren letzten Fortschrittsframe und ihre abschließende fatal-Zeile, statt den Grund unter Redraw-Frames zu begraben.
- Der Renderer lädt einen UI-Sprachkatalog statt elf, legt die Sprache fest, bevor das erste App-Modul ausgewertet wird, und lädt beim Auswählen einen Oberflächen-Chunk vor; /inherit überträgt eine bestehende Unterhaltung in eine neue Sitzung auf der aktuell gewählten Route.
- Die Namensnennung von Drittanbietern erfolgt allein durch LICENSES und NOTICE.

## v0.9.139 - 2026-08-20

- Antigravity OAuth kommt als Anbieter: Eine Google-Anmeldung stellt Gemini 3.x und Claude über das Cloud-Code-Assist-Gateway bereit, wobei Anmeldung, Token-Aktualisierung und Endpoint-Failover der bestehenden OAuth-Anbieterform folgen.
- Agenten haben jetzt genau zwei Zustände, ein festgelegtes Modell oder aus, und die Websuche löst das Hauptmodell auf, wenn ihre Route nicht gesetzt ist.
- Gekoppelte Browser erreichen die Desktop-Operationsoberfläche – Projektanweisungen, Ordnernavigation und Orte sowie den Git-Vertrag – über ein gemeinsames Argumentvalidierungsmodul, während der Relay-Sitzungszustand als clientbezogene kompakte Deltas in binären E2EE-Frames reist.
- Die Web-App liefert jetzt vorkomprimierte brotli- und gzip-Assets aus, hält Hintergrund-Warmups und Schriften auf getakteten oder langsamen Verbindungen zurück, skaliert Bildanhänge und Diktat-Audio vor dem Upload, lässt den Live-Blur der angehefteten Statusinsel auf Smartphones weg und zeichnet den Markenakzent in Google-Blau.
- Das Runtime-Staging und Asar-Packing unter Windows überstehen Repo-Lifecycle-Skripte und vorübergehende Dateisperren durch Virenschutz, und die Statuszeile der TUI berechnet die Zahl laufender Shells direkt auf dem Sofortpfad.

## v0.9.138 - 2026-08-19

- Remote-Websitzungen nutzen jetzt clientbezogene Abonnements, binäre E2EE-Frames, kompakte Zustands-/Katalog-Deltas, Terminal-Batching und Paint-Latenz-Sonden, was das Übertragungsvolumen verringert und die Live-Wiederherstellung auf langsamen Verbindungen bewahrt.
- Das Scrollen im Web-Transkript und die Eingabe im Eingabefeld bleiben bei gleichzeitigen Remote-Snapshots, Sitzungswechseln und mobilem Rendering visuell stabil.
- Runtime-Kontext, Wiederherstellung von Anbieteranfragen, Hintergrund-Task-Benachrichtigungen und Wiederherstellung von Abschlüssen sind über lang laufende Sitzungen hinweg gehärtet.

## v0.9.137 - 2026-08-19

- Die Wiederherstellung bei Remote-Wiederverbindung aktualisiert jetzt Sitzungskataloge und eingehängte Transkript-Lanes, und das Update-Steuerelement führt die Schaltflächengruppe der Titelleiste an.

## v0.9.136 - 2026-08-19

- Die ausgemusterte Discord-/Telegram-Messaging- und Kanalsitzungs-Infrastruktur wird entfernt, während mobile Systemleisten durchgehend schwarz bleiben.

## v0.9.135 - 2026-08-18

- Der Desktop bewahrt jetzt Bereichslayouts, Seitenleistenzustand, Panel-Geometrie und Eingabeentwürfe über Neuladungen und FastDirect-Neustarts hinweg, mit erweiterter Renderer-Regressionsabdeckung.
- Die Shell-Ausführung härtet jetzt das Bereinigen der Umgebung, den Warm-Standby, die Wiederherstellung von Hintergrundabschlüssen, die native Prozessbehandlung und das Tool-Routing in interaktiven und Headless-Sitzungen.
- Native Spawn-Linux-Releases sind statisch gelinkt, Graph-Suche und Recall-Berichte sind gehärtet, und das Terminal-Bench-Routing sowie die Berichts-Tools wurden aktualisiert.

## v0.9.134 - 2026-08-17

- Der Desktop liefert jetzt die gewählte Wortmarke aus, einen einheitlichen Modellrouten-Editor mit Modellparametern und persistierter Listenreihenfolge und entpackt node-pty neben dem gepackten Daemon.
- Die Sitzungskomprimierung ist nach Eigentümer fest gesperrt: Agentensitzungen bleiben semantisch, Nutzersitzungen verwenden recall-fasttrack. Die Einstellungen listen Core-Erinnerungen nicht mehr auf (sie leben am Projekt), und das Windows-Abnahmeinventar stimmt überein.

- Anbieter- und Tool-Integrationen umfassen jetzt den OAuth-Lebenszyklus und die Token-Wiederherstellung über Anthropic, Cursor, Grok und OpenAI, die Grok-spezifische Normalisierung von Tool-Schemas und das zerlegte Pfad-/Muster-Fan-out von Suche und grep.
- Sitzungsorchestrierung und TUI-Workflows erzwingen jetzt die Bindung an die Eigentümersitzung, bewahren abgeschlossene Übergabe- und Hintergrundabschluss-Karten über Wiederherstellungen hinweg, behalten ausgelagerte wartende Prompts bei und klassifizieren Ergebnisse über Befehlsfehler, Tool-Fehler und harmlose Fehltreffer hinweg.
- Die Desktop-Workspace-Navigation bewahrt jetzt die Sitzungstitel der Bereiche bei Ziehinteraktionen, ergänzt Wiederholungsversuche bei der Kaltstart-Wiederherstellung des Workspace, die abgebrochene Tabs verhindern, und aktualisiert die Onboarding- und Fähigkeitskonfigurationspanels.

## v0.9.133 - 2026-08-16

- Die reine Anbieter-Evidenzprojektion legt jetzt wiederholte typisierte Dateipfade innerhalb von Mutationsepochen als Aliasse an, bewahrt exakte Tool-Hüllen und rekonstruierbare Pfade und verringert den kumulativen Kontext in langen Sitzungen.
- Die Git-Ausführung teilt sich jetzt eine Mutationsrichtlinie über Orchestrierung und Evidenzprojektion, serialisiert repositoryweite Schreibvorgänge gegenüber Dateibearbeitungen, nutzt baumeigene native Prozesse und macht wartende Sperren abbrechbar.

## v0.9.132 - 2026-08-16

- Die Tool-Ausführung legt jetzt den vollständigen Shell-Exit-Status offen, ergänzt eine dedizierte Git-Oberfläche, stärkt die atomare Patch-Erstellung und die Diagnose und verbessert die Integrität von Suche, Listen, Code-Graph und nativem Graph unter gleichzeitiger Last.
- Sitzungskomprimierung, Anbieter-/Bildwiederherstellung, Evidenzverfolgung, Shard-Gesundheit und die Lead-Runtime-Bereinigung bewahren jetzt Zustand über Fehler hinweg, ohne degradierte Worker zu verdecken oder unnötige Fallback-Arbeit auszulösen.
- Desktop-Routing, Agentenaktivität, wiederhergestellter Bereichszustand und gestreamtes Markdown-Rendering bleiben in Live- und fortgesetzten Unterhaltungen jetzt reaktionsschnell und visuell konsistent.

## v0.9.131 - 2026-08-14

- Release-Gates laufen jetzt automatisch mit inkrementeller Pfadauswahl, Desktop-Plattform-Runtimes werden vor dem Packaging vorbereitet, native Graph-Builds nutzen ein schnelleres reproduzierbares Profil, und das Produktions-Deployment von Web/Relay umfasst atomares Rollback sowie Hash- und Gesundheitsverifizierung.
- Desktop-Release-Lanes packen jetzt, sobald ihre passende Runtime bereit ist, Compiler-Caches des Graphen bleiben zwischen Reproduzierbarkeits-Builds isoliert, Relay-Installationen sind per Lockfile festgelegt, und das Release-Timing warnt bei Regressionen von 10 %.
- Die Agentenbereinigung hält Projektionen des Lead-Pools nicht mehr für Child-Worker, sodass das Entsorgen einer anderen Runtime weder die aktive Desktop-Unterhaltung schließen noch eine akzeptierte Folgenachricht verwerfen kann.

## v0.9.130 - 2026-08-14

- Die Anbieter- und Sitzungswiederherstellung klassifiziert vorübergehende Stream-Fehler jetzt einheitlich, wiederholt von Bildern abgelehnte Durchläufe, ohne die Nutzerabsicht zu verlieren, und bewahrt Unterbrechungs-, Zusammenfassungs- und Endergebniszustand über Gemini- und OpenAI-Transporte hinweg.
- Tool-Fehler werden ohne Verschmutzung durch Test-Traces persistiert, die Shell-Richtlinie vermeidet Fehlalarme bei in Anführungszeichen stehenden Skripten, und native Pfade für Suche/Lesen/Listen/Stat teilen sich abbrechbare Arbeit, wobei frische Watcher-Invalidierung und das Verhalten von grep/glob auf exakte Dateien unter Last erhalten bleiben.
- Desktop-Studio, Nutzung, Agentenaktivität, Bereichslayout, Lokalisierung und die Darstellung der Worker-Tags bleiben in wiederhergestellten und Live-Sitzungen jetzt aufeinander abgestimmt.

## v0.9.129 - 2026-08-14

- Headless exec läuft jetzt standardmäßig auf einer echten Solo-Oberfläche: Websuche und Memory-Tools bleiben aus, es sei denn, --web-search / --memory schalten sie wieder ein, Shell-Kindprozesse erben einen erzwungenen No-Egress-Proxy (Loopback bleibt erreichbar), und die Umgebungszeile der Sitzung nennt network=offline, damit Modelle nie versuchen, auf das Web zuzugreifen.

## v0.9.128 - 2026-08-14

- Erkundungs-Tools enden jetzt in der Suchrunde: grep verwendet sein Ausgabebudget für gerankte Quellblöcke (Treffer seltener Zweige zuerst), find verwirft reine Rausch-Fuzzy-Ergebnisse, und code_graph-Symbol-Outlines filtern vor dem Kappen und beachten Body-Anfragen.
- Die Agentenführung bündelt einen bestgeleiteten Aufruf pro Unbekannter statt spekulativer Multi-Tool-Fächerung, was den Token-Verbrauch im Benchmark um ein Drittel senkt, ohne dass sich die Bestehensquote ändert.
- Härtung der Sitzungswiederherstellung und der Runtime-Resilienz bei nativer Suche, Shell-Vertrag und read-/list-Tooling.

## v0.9.127 - 2026-08-14

- Native Binärdateien haben jetzt eine einzige kanonische Heimat in GitHub Releases: npm liefert nur die CLI aus, während CLI-Läufe Assets bei Bedarf verifizieren und cachen und Desktop-Builds dieselben verifizierten Plattform-Assets einbetten.

## v0.9.126 - 2026-08-14

- Die native Suche behandelt jetzt den vollständigen internen grep-/find-Vertrag, bewahrt Regex-Wiederherstellungsfehler und überlappt die Suche des ersten Durchlaufs mit dem Code-Graph-Warmup.

## v0.9.125 - 2026-08-13

- Shell- und Hintergrund-Task-Ausführung nutzen jetzt einen hash-fixierten nativen Prozessmanager unter Windows, Linux und macOS, ohne Fallback über Umgebung, lokalen Build, Dateiregister, Standby-Shell oder Node-Prozess.
- Native Pfade für Suche, Patch, Download, Medien, Recall, Webhook und Sitzung erzwingen jetzt begrenzte Ressourcen, strengere Eigentümerschaft sowie gehärtete Transport- und Release-Lieferketten-Prüfungen.
- Die Extraktion der Memory-Runtime akzeptiert jetzt verifizierte Links innerhalb des Archivs, weist aber weiterhin Traversal, externe Links und spezielle Tar-Einträge zurück.
- Das Verhalten von Desktop-Projekt, Terminal, Update, Remote-Kopplung, Relay und Bereichen enthält jetzt die konsolidierten Sicherheits-, Wiederherstellungs- und Responsive-Layout-Korrekturen.

## v0.9.124 - 2026-08-12

- Die Desktop-Agentenaktivität gruppiert jetzt jede aktive Sitzung unabhängig vom fokussierten Tab, wiederhergestellte Sitzungsbereiche wärmen korrekt vor, und bestehende Sitzungen akzeptieren Folgeeingaben, ohne auf die Bestätigung des Hosts zu warten.
- Der Sitzungstransport von Desktop und Daemon übersteht jetzt Start-Wettläufe, veraltete Steuersitzungen, vorübergehenden Socket-Verlust und Stream-Wiederherstellung an Ort und Stelle, während die Remote-Eigentümerschaft über Sitzungsfokuswechsel hinweg global bleibt.
- Die Git-Commit-Einstellungen trennen jetzt das sichtbare Beispiel von den KI-Anweisungen, serialisieren sich überlappende Speicherungen und validieren und korrigieren die Ausgabe im Conventional-Commit-Format, bevor sie akzeptiert wird.
- Core Memory spiegelt kuratierten und generierten Kontext jetzt in eine atomare, revisionsgeschützte Datei, sodass Sitzungen Memory mit Geltungsbereich laden können, ohne die Memory-Runtime kalt zu starten, wobei Mutationen den Spiegel aktualisieren.
- Die Transkriptverankerung der TUI und die Behandlung der Escape-Auswahl vermeiden visuelle Sprünge und versehentliche Wiederherstellung der Warteschlange, während der Refusal-Fallback von Terminal-Bench dem Beendigungsgrund der Runtime auch nach gestreamter Erzählung folgt.

## v0.9.123 - 2026-08-12

- Die Anbieter-Einrichtung im Desktop stellt veraltete Steuersitzungen jetzt wieder her, ohne rohe Transportfehler preiszugeben, und der Prompt-Verlauf greift nur bei einem leeren Entwurf.
- Die Pfadsuche vermeidet kalte Vollbaum-Sweeps, fasst Watcher-Prewarms zusammen und verschärft native Suchfristen, Bulk-Nebenläufigkeit und Prozess-Snapshots.
- Die Hinweise zum Timeout asynchroner Shells unterscheiden jetzt unbegrenzte Hintergrundarbeit von expliziten Kill-Fristen.

## v0.9.122 - 2026-08-11

- Die Regeln für das Tool-Routing zentralisieren jetzt Pfadkonventionen, entfernen doppelte Batching-Hinweise und verlangen eine schreibgeschützte Inspektion nur, wenn Evidenz gefährdet ist.
- Der Anthropic-Benchmark-Preflight löst Anbieter-Importe jetzt korrekt aus isolierten temporären Harness-Snapshots auf.

## v0.9.121 - 2026-08-11

- Die Regeln zur Tool-Ausführung und die Shell-Diagnose unterscheiden jetzt eindeutige Pfad-Fehltreffer, vertrauen verifizierten Hüllen, behalten Wertprüfungen im selben Durchlauf bei und machen Command-not-found-Fakten aus stderr sichtbar.
- Die Transkript-Virtualisierung des Desktops hält jetzt die Endpunkte der nativen Textauswahl während des Autoscrolls beim Ziehen fest, während Hilfs-Starter Symbol und Text in inhaltsbemessenen Zeilen ausrichten.

## v0.9.120 - 2026-08-11

- Shell-Hintergrund-Tasks behalten jetzt ihre Eigentümersitzung und ihren Daemon, nachdem jede Ansicht sich gelöst hat, sodass das Entfernen im Leerlauf den Task nicht abbrechen kann, bevor sein Abschluss zugestellt wurde.

## v0.9.119 - 2026-08-11

- Native Reproduzierbarkeits-Builds für Graph und Token laufen jetzt parallel auf unabhängigen Runnern, während sich die DMG- und ZIP-Uploads für macOS Intel überlappen und hängende Übertragungen zügig abbrechen.
- Desktop-Projektnavigation, Hilfsoberflächen, Transkriptfokus und das Verhalten der mitgelieferten Virtualisierung werden zusammen mit strafferen Tool-Ausführungsstilen und Dateisystem-Prozesswiederverwendung verfeinert.
- Die Anhangsbehandlung für Discord und Telegram bewahrt die begrenzte Medienzustellung und validiert das Upload-Verhalten von Telegram direkt.

## v0.9.118 - 2026-08-11

- Der Desktop konsolidiert Agenten, Suche und Source Control im Hilfs-Dock, hält Utilities beim Starten von Tools ausgewählt und gleicht die Behandlung von Warnung gegenüber Fehler bei wiederhergestellten und Live-Tool-Karten an.
- Dateilisten und native Suche fassen jetzt gleichzeitige Enumeration zusammen, unterstützen abbrechbare persistente Anfragen und Prozess-Snapshots und bewahren das begrenzte Fallback-Verhalten bei starkem Dateisystem-Fan-out.
- Code-Graph-Batching, PowerShell-Standby-Wiederverwendung, Shell-Prozessbaum-Verfolgung und Cache-Invalidierung sind gegen gleichzeitige Arbeit und veralteten Zustand gehärtet.

## v0.9.117 - 2026-08-11

- Die Prompt-Übermittlung im Desktop unterstützt jetzt das sofortige Einreihen per Enter und die präzise Wiederherstellung von ausstehendem Text und Anhängen per Esc, während das Transkript-Scrollen Virtualizer-Korrekturen während aktiver Leserbewegung zurückstellt.
- Die Desktop-Utilities zeigen jetzt direkte Starter für Studio, Terminal und Explorer mit lokalisierten Beschreibungen, während die Aktivitätsleiste die kreative Utilities-Identität und eine aufgefrischte Nutzungsdarstellung verwendet.
- Veraltete modellseitige Kanalaktionen und ihre Anbieter-Dispatch-Infrastruktur werden entfernt, sodass der beworbene Tool-Katalog mit der Runtime-Oberfläche übereinstimmt.
- Die Hinweise zur Tool-Ausführung straffen gebündelte Evidenz und Verifizierung im selben Durchlauf, während gleichzeitige Dateisystem-, Graph-, Patch- und Shell-Schübe eine begrenzte Behandlung von Threadpool, Spawn-Lane und Erreichbarkeitsdruck erhalten.

## v0.9.116 - 2026-08-11

- Die Terminal-Bench-H5-Rundenanalyse ergänzt belohnte Task-Traces und aggregierte Rundenzahlen für den abschließenden Vergleich bei hohem Aufwand.

## v0.9.115 - 2026-08-11

- Die Terminal-Bench-H4-Rundenanalyse erfasst erfolgreiche Task-Sonden bei hohem Aufwand und deren Rhythmus aus Abruf, Patch und Verifizierung.
- Die Hinweise zur Tool-Ausführung behandeln Aufgabenfakten und bewiesene Prüfungen jetzt als dauerhaft bekannten Zustand und halten die Patch-Verifizierung im selben Ausführungsdurchlauf.

## v0.9.114 - 2026-08-11

- Erratene Tool-Identitäten werden jetzt vor abhängigen Aufrufen verifiziert, mit einer H3-Terminal-Bench-Rundenanalyse, die die daraus entstehenden Abrufmuster festhält.

## v0.9.113 - 2026-08-11

- Die Tool-Hinweise bündeln jetzt unterschiedliche Evidenzproben und vermeiden redundante Aktivierung zurückgestellter Tools oder Projekte, wobei die Terminal-Bench-Rundenanalyse verbleibende serielle Sondenmuster erfasst.

## v0.9.112 - 2026-08-11

- Desktop-Oberflächen für Utilities, Aktivität, Transkript, Einstellungen und Repository werden um fokussierte Feature-Konfiguration und kompakte Regressionen vereinfacht.
- Anbieterwiederherstellung, Shell-/Listen-Diagnose und Release-Verifizierung werden in kleinere, für den Versand kritische Suites konsolidiert, ohne ihre Transport-, Asset- oder Packaging-Verträge zu schwächen.

## v0.9.111 - 2026-08-11

- Die Repository-Navigation nutzt jetzt die direkte eingebaute Tool-Oberfläche ohne separaten Explorer-Agenten, was Routing-Aufwand und Legacy-Konfiguration verringert.
- OpenAI-WebSocket-Wiederholungsentscheidungen bewahren aktuelle Auth-, Drosselungs- und Abbruchfehler, während die Wiederherstellung des Sitzungstransports und die Deduplizierung von Abschlüssen gehärtet werden.
- Tool-Batching, Graph-Fan-out, Fortschrittsberichte sowie das Verhalten von Desktop-Transkript, Einstellungen und Hilfs-Dock werden mit fokussierten Regressionen verschlankt.
- Terminal-Bench-2.1-Profile, fortsetzbare Läufe, unveränderliche Harness-Snapshots und Kostenabrechnung werden für reproduzierbare native Vergleiche verschärft.

## v0.9.110 - 2026-08-11

- Anbieter-Transporte begrenzen jetzt Nicht-Stream-Stillstände bei Anthropic, unterscheiden wiederholbare Transportfehler von Modellverweigerungen, bewahren die Reasoning-Kontinuität von OpenAI bei der Wiederherstellung und wärmen kompatible WebSocket-Sitzungen vor.
- Die Tools patch, list und shell beheben eindeutige Pfad- oder Kontextabweichungen in einem Aufruf, behalten aber die Schutzvorkehrungen gegen Mehrdeutigkeit, Symlinks und destruktive Befehle bei.
- Die Vervollständigung von Sitzungstiteln und der Markdown-Quell-Fallback sind widerstandsfähiger, mit fokussierten Regressionen für Anbieter, Renderer, Tools und Routing.
- Die Diagnose von Terminal-Bench 2.1, faire native Baselines, Nutzungsabrechnung und reproduzierbare Experimente zum Reasoning-Replay werden erweitert.

## v0.9.109 - 2026-08-10

- Shell-Befehle, die mit einem Exit-Code ungleich null enden, werden als Befehlsergebnisse statt als Tool-Fehler behandelt, mit konsistentem Status in Runtime und TUI.
- Tool-Routing, Explorer-Limits, Output-Style-Verträge und ihre Regressionssuites werden verschärft, um redundante Arbeit zu vermeiden und dabei knappe Berichte für Nutzer zu bewahren.
- Compact-Patch-Wurzeln legen jetzt sowohl die Schreibgrenze als auch das relative Pfadkoordinatensystem fest, einschließlich klarerer Wiederherstellungshinweise.

## v0.9.108 - 2026-08-10

- Das Compact-Patch-Parsing akzeptiert ältere Begin/End-Wrapper um Compact-Abschnitte und lässt kanonische V4A-Eingaben unverändert.

## v0.9.107 - 2026-08-10

- Nicht interaktive Automatisierungs- und Benchmark-Sitzungen verwenden ausdrücklich den impliziten Genehmigungskontext, während interaktive Workflows ihr Nutzer-Genehmigungs-Gate behalten.

## v0.9.106 - 2026-08-10

- MCP-Clients, Tool-Discovery, Anweisungen, Ausführung, zurückgestellte Aktualisierung und Abbau sind nach Runtime-Geltungsbereich isoliert, sodass gleichnamige Server nicht zwischen gleichzeitigen Sitzungen oder eigenständigen Agenten durchsickern können.

## v0.9.105 - 2026-08-10

- Remote-Zugriff erfolgt nur noch über die Web-App: Das ausgemusterte Capacitor-/Android-Paket, APK-Download-Routen, Native-Shell-Hooks und die Versionsverdrahtung des mobilen Releases werden entfernt, während das Relay-Deployment einen expliziten Renderer-Staging-Schritt erhält.
- Tool-Aufrufe normalisieren Eingaben für das aktuelle Projekt jetzt zu kompakten relativen Pfaden, weisen nicht passende oder redundante Geltungsbereiche einheitlich zurück und wahren Parität über die Verträge von Shell, Patch, Graph, Explore und eingebauten Tools.
- Die Kontextberichterstattung trennt die für den Anbieter sichtbare Nutzung vom Komprimierungsdruck und der konfigurierten Reserve, während das adaptive Thinking von Anthropic den Anzeigemodus der API überlässt, sofern ein Betreiber ihn nicht ausdrücklich überschreibt.
- Entwürfe neuer Aufgaben behalten ihren eigenen Projekt-Tab, wenn ein Projekt ausgewählt oder registriert wird, und erfolgreiche Fast-Änderungen der Sitzung füllen den nächsten passenden Entwurf vor, ohne eine abweichende Modellwahl zu ersetzen.

## v0.9.104 - 2026-08-09

- Das Tool-Routing lokalisiert unbekannte Repository-Koordinaten jetzt einmal, weist jede Evidenzfacette einem dedizierten Tool zu, bündelt nur unabhängige Aufrufe und hält Textbearbeitungen und Verifizierung hinter der Patch-Ausführungsbarriere.
- Die Verzeichnisinspektion legt Dotfiles und Dateimetadaten ohne Shell-Erkundung offen, während delegationsfreie Workflows das ungenutzte Lead-Briefing weglassen und eine kleinere, an den Fähigkeiten ausgerichtete Tool-Oberfläche verwenden.

## v0.9.103 - 2026-08-08

- Desktop-Navigation, Eingabe, Studio, Einstellungen und Transkriptoberflächen teilen sich jetzt ein straffer responsives Layout, mit stärkerem Folgen beim virtuellen Scrollen, Behandlung lokaler Dateien und erweiterter DOM-Regressionsabdeckung.
- Der Remote-Renderer wird als installierbare Web-App mit stabilem Manifest, Symbol und reinem Netzwerk-Service-Worker ausgeliefert, während das Relay diese Assets mit den erforderlichen Content-Types für Manifest und Service Worker ausliefert.
- Die Solo-Ausführung trägt keine veralteten Agentendefinitionen für Debugger, Scheduler-Task oder Webhook-Handler mehr und entfernt ihr veraltetes Routing-/Cache-Protokoll, sodass eingebaute Dienste von bearbeitbaren benutzerdefinierten Agenten getrennt bleiben.
- Die gehostete Codex-Bildgenerierung wählt für unterstützte Modelle das Bild-Tool ausdrücklich aus, mit fokussierter Abdeckung des Request-Bodys.

## v0.9.102 - 2026-08-08

- Wartungs-Versionssprung; keine funktionalen Änderungen gegenüber v0.9.101.

## v0.9.101 - 2026-08-08

- Escape holt jetzt wartende, noch unverarbeitete Nachrichten vor allem anderen – Warteschlangenreihenfolge zuerst – in das Eingabefeld zurück, sodass ein Esc mitten im Durchlauf die wartende Folgenachricht bearbeitet, statt den Durchlauf zu unterbrechen; ein zweiter Druck bricht weiterhin ab.
- Workflows sind reine Arbeitsstil-Definitionen: Pakete tragen keine Agentenliste mehr. Jeder definierte Agent (eingebaut und benutzerdefiniert) steht jedem delegierenden Workflow zur Verfügung, Solo bleibt über `delegation: none` delegationsfrei, und das Löschen eines benutzerdefinierten Agenten entfernt ihn auf einmal von jeder Oberfläche, einschließlich Spawn-by-name.
- Einstellungen → Allgemein erhielt unabhängige Schalter für Websuche, Explorer und Erinnerungen; Erinnerungen steuern jetzt die Tools memory/recall plus die Injektion von Core Memory, während Hintergrund-Memory-Zyklen als eigener Schalter zu Kontext wanderten.
- Headless-Rollenläufe und Bench-Sitzungen starten mit ausgeschaltetem Explorer, ausgeschalteter Websuche und ausgeschalteten Erinnerungen (klassische Oberfläche) und schalten sie pro Lauf über Flags oder MIXDOG_FEATURE_*-Variablen wieder ein.
- Die gemeinsame Tool-Richtlinie streicht die obligatorische Verifizierungsrunde nach Bearbeitungen, nimmt pro Nachschlagen die günstigste ausreichende Evidenz und definiert Explore als einfache Quellsuche über Quellbäume und Dateien mit einem konkreten Ziel pro Anfrage.

## v0.9.100 - 2026-08-07

- Das Styling des Kontextbefehls hängt nicht mehr davon ab, zuerst die Einstellungen zu öffnen, und kollidiert nicht mehr mit der globalen Kontextklasse von Monaco; das Wiederanhängen des Transkripts macht eine kleine Radbewegung des Lesers nicht mehr rückgängig.
- Desktop-Packager stellen npm-Downloads jetzt mit einem reinen Abhängigkeits-Cache-Schlüssel wieder her, sodass Versionsstempel von Releases nicht jede Plattforminstallation kalt starten.
- Verborgene Entwürfe gelten als fortsetzbare Arbeit statt als veröffentlichte Releases, was verhindert, dass fehlgeschlagene Releases eine zusätzliche Patch-Version verbrauchen.

## v0.9.99 - 2026-08-07

- Die Typografie des Desktop-Transkripts trennt jetzt Inhalt, Betriebsstatus und Metadaten in eine ruhigere Hierarchie, während Fast ein kompaktes zustandsbehaftetes Symbol verwendet.
- Der Explorer-Abruf fächert jetzt jede konkrete Locator-Facette einmal auf, bewahrt zurückgegebene Pfade wörtlich und beendet die begrenzte Wiederherstellung, statt einen schwachen oder rekonstruierten Anker zurückzugeben.
- Synchrone Lesevorgänge des Modellkatalogs starten keine implizite globale Netzwerkanfrage mehr. Das Sitzungs-Warmup bleibt der einzige Eigentümer der Remote-Katalog-I/O, sodass vom Anbieter injizierte Transporte bei einer Kaltinstallation hermetisch bleiben.
- Die isolierte Release-Lane bereitet eine verifizierte native Code-Graph-Runtime jetzt explizit vor, statt von einer Umgebungs-Binärdatei abzuhängen, die ein früherer Job hinterlassen hat.
- Intel-macOS-Release-Assets nutzen begrenzte HTTP/1.1-Uploads Datei für Datei mit Remote-Abschlussprüfungen und Wiederholungen, sodass eine hängende CLI-Übertragung nicht das gesamte Release unbegrenzt aufhält.
- Die Wiederherstellung unveröffentlichter Releases derselben Version faltet ihre angesammelten Notizen jetzt in diese Version, bevor veröffentlicht wird, statt ausgelieferte Arbeit als Unreleased gekennzeichnet zu lassen.

## v0.9.98 - 2026-08-07

- Die Remote-Browser-Kopplung etabliert jetzt einen authentifizierten Ende-zu-Ende-verschlüsselten Kanal, bevor Sitzungszustand, Terminaldaten oder RPC-Nutzlast das Relay passieren können; unverschlüsselte Medien-Lanes bleiben geschlossen.
- Desktop-Anhänge bewahren Dateiidentität und Metadaten über die Sitzungsgrenze hinweg, mit begrenzter Bild-/PDF-Extraktion und gemeinsamer Medien-Normalisierung für Anbietereingaben.
- Desktop-Onboarding und zugehörige Einstellungstexte sind in jeder ausgelieferten Sprache lokalisiert, während IME-Komposition, virtuelles Transkript-Folgen und Fast-Mode-Steuerelemente sich in lang laufenden Bereichen einheitlich verhalten.
- Sitzungswiederherstellung, Zustellung ausstehender Nachrichten, Anbieter-Katalog-Caching, Titelgenerierung, Worktree-Snapshots und begrenzte Runtime-Metriken werden rund um den einheitlichen Sitzungsdienst verschärft.
- Die Release-Validierung ist in parallele Lanes aufgeteilt, die Desktop-Kompilierung überlappt mit den Gates, vorbereitete Runtimes werden gecacht, und Plattformpakete werden in einen verborgenen Entwurf hochgeladen, bevor atomar veröffentlicht wird. Nur für den Renderer bestimmte Abhängigkeiten werden im Desktop-Archiv nicht mehr dupliziert, was den Windows-Installer um etwa ein Drittel verkleinert.

## v0.9.97 - 2026-08-07

- Sitzungsprotokoll 1 trägt jetzt einen expliziten Kompatibilitätsindex, sodass neuere Clients ältere Daemons ablehnen können, während ältere Clients sich über die unterstützte Kompatibilitätsoberfläche anbinden können, ohne parallele Engine-/Backend-Stacks.
- Desktop-, Terminal-, Kanal-, OAuth- und Memory-Abläufe teilen sich jetzt den einheitlichen maschinenweiten Sitzungs-Daemon; veraltete Engine-/Backend-Transporte, Fallbacks und Kompatibilitäts-Shims wurden aus der Entwicklungslinie entfernt.
- Sitzungs-Eigentümerschaft und Tool-Workload-Gates koordinieren parallele Shell-, Patch-, Read-, Code-Graph-, Memory- und Kanalarbeit mit fairer Zulassung, weniger doppelter I/O und stärkerer Abbruch-/Wiederherstellungsabdeckung.
- Mehrbereichsfokus im Desktop, Tab-Ziehen, Review-Zustand, Benachrichtigungen, Anbieterbenennung, Updater-Diagnose und das Packaging von Entwicklungs-Updates wurden verschärft, mit erweiterten Regressionstests für Renderer und Sitzungstransport.
- Terminal-Bench-Reproduktionsbefehle und Kostenvalidierung verweisen jetzt auf den exakten archivierten Lauf und scheitern klar, wenn eine angeforderte Trial-Menge fehlt.

## v0.9.96 - 2026-08-07

- Die Release-Disziplin verlangt jetzt, dass jedes App-Paket vorab hochgezählt wird, wenn sich das Engine-Wire-Protokoll ändert, hält Workspace-Versionen synchron und veröffentlicht diese ausstehende Identität ohne versehentliche zweite Erhöhung.
- Entwicklungs- und installierte Oberflächen teilen sich weiterhin den bestehenden Daten- und Authentifizierungsspeicher; Protokoll-/Versionsdisziplin verhindert Daemon-Versionsabweichungen bei gleicher Version, ohne Zugangsdaten hinter einem neuen Profil zu verbergen.
- Die Release-Validierung gated jetzt das Plattform-Packaging und entfernt einen doppelten Code-Graph-Lauf, wodurch fünf teure Paket-Jobs vermieden werden, wenn ein fokussiertes Gate fehlschlägt.
- Desktop-Protokollkonflikte erklären jetzt den Wiederherstellungsweg über Update bzw. Schließen und erneutes Öffnen, statt eine rohe Sitzungstransport-Ausnahme zu zeigen.
- Der einheitliche Protocol-1-Daemon entfernt den doppelten Desktop-Sitzungshost, stellt das Wiederverbindungs-/Resync-Verhalten des Daemons wieder her und bewahrt abgeschlossene Tool-Arbeit über Zeitüberschreitungs- und Abbruchgrenzen hinweg.

## v0.9.95 - 2026-08-06

- Ein maschinenglobaler Prozess besitzt jede Live-Sitzung, und die Terminal-TUI sowie jedes Desktop-Fenster binden sich als Ansichten über einen 127.0.0.1-HTTP+SSE-Transport an, sodass zwischen den Oberflächen keine Eigentümer-/Betrachter-Rolle ausgehandelt werden muss.
- Gesendete Prompts können zwischen Oberflächen nicht mehr verloren gehen. Das Senden einer Daemon-Ansicht behält seine synchrone Antwort, wird aber wiederholt, bis die Engine es annimmt (und nach einem Daemon-Neustart erneut zugestellt), ein Live-Share-Submit wird vom Eigentümer bestätigt und fällt auf den dauerhaften Spool zurück, wenn er abgelehnt oder unbestätigt bleibt, und die Warteschlange verwirft eine erneut zugestellte Submission-ID, statt die Nachricht zweimal zu senden.
- Editieren über Clients hinweg: Das Fortsetzen einer Sitzung, die eine andere Ansicht bereits hält, übernimmt jene Live-Engine, statt eine zweite Kopie zu laden, Engine-Frames werden an jede Ansicht verteilt, und eine Engine endet erst mit ihrer LETZTEN Ansicht – sodass ein Terminal und ein Desktop-Fenster eine Sitzung Durchlauf für Durchlauf gemeinsam steuern können.

## v0.9.94 - 2026-08-05

- Die Desktop-Tab-Leiste verkleinert Tabs gemeinsam in Richtung der Untergrenzen für aktiv/inaktiv, wobei jeder Tab sichtbar bleibt, statt zu scrollen, und Touch-Shells klappen zu einer Umschalterliste aus Titel + Anzahl zusammen.
- Gestreamtes Markdown heilt das Live-Ende (nicht geschlossene `**`, `` ` ``, `~~`) und begrenzt die Geometriesperre von Fenced Code auf seinen eigenen Chunk, sodass Überschriften, Listen und Fettdruck formatiert werden, während das Modell noch tippt.
- Die Durchlaufprüfung wanderte in die gescrollte Timeline (Durchlauf-Diffs reisen mit dem Thread), was die Verschiebung des Eingabestapels beim Betreten einer Sitzung beendet; Hinweise im Warnton verwenden jetzt das bernsteinfarbene Statuspaar statt des neutralen.
- Das native Beschriftungsband ist transparent, sodass die DOM-Titelleiste und Dialog-Scrims es direkt abdunkeln; das ◀-▶-Paar zum Bereichswechsel ist ausgemustert (Alt+Links/Rechts behält den Fokuszyklus), und Projektdialoge halten den Anspruch auf die Titelleistenabdunklung.
- Die Desktop-UI-Aufnahme steuert „New task“ und Einstellungen über Strg+N / Strg+, an, legt die Aufnahmesprache fest und prüft das schmale 360px-Einstellungslayout.
- Verfeinerungen am TUI-Transkriptfenster und am Jitter-Harness sowie Desktop-Sonden für Wettläufe bei der Sitzungsauswahl.

## v0.9.93 - 2026-08-04

- Abhängigkeitsaudit auf null für Core und Desktop: `npm audit fix` für fast-uri, ip-address, hono/@hono/node-server, Root-undici und brace-expansion; das verschachtelte undici-Override von discord.js wurde auf 6.28.0 angehoben; das Desktop-`dompurify`-Override `^3.4.12` beseitigt den Monaco-XSS-Stapel.
- README-Feature-Audit: Desktop-Workbench-Abschnitt, Details zum Memory-Subsystem, QR-Relay-Kopplung, Cron mit Ruhezeiten und lokale Whisper-Transkription, parallele Bereichssitzungen, Onboarding-Assistent.
- Discord: Der letzte registrierte Slash-Befehl (`/stop`) wurde entfernt; beim Start werden weiterhin veraltete globale/Gilden-Befehlssätze gelöscht.
- Terminal-Bench 2.1: korrigierte Ergebnisse, Ersatz-Vergleichsdiagramme und Reproduktions-/Verifizierungsskripte.
- CI: Deploy ist jetzt der einzige Release-Einstiegspunkt (Token-Lieferkette eingefaltet, Hintertüren per Tag-Push entfernt) mit einem Changelog-Release-Gate.
- Paketversionen auf 0.9.92 vereinheitlicht (Mobile/Relay angeglichen) und die Repository-Historie auf eine saubere Wurzel zusammengeführt.

## v0.9.92 - 2026-08-02

- Basis-Release: npm-Paket, Desktop-Installer und native Supply-Chain-Assets (Runtime, Patch, Graph, Token, Sprach-Runtime).



