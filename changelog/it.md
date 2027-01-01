# Registro delle modifiche

Modifiche rilevanti, dalla più recente. La pipeline di deploy rifiuta di rilasciare finché la sezione Unreleased è vuota, e la contrassegna con la versione rilasciata.

## Unreleased

<!-- release banner
title: Quale modello per ciascun ruolo?
text: Scopri la configurazione di orchestrazione usata dal maintainer di Mixdog e una per un solo abbonamento.
picture: drawn:roles
alt: Lead che affida il lavoro a Worker, Reviewer e Web Search, ciascun ruolo con un modello diverso
open: blog:orchestration-models

title: Mixdog rende la tua IA più stupida?
text: Come Mixdog evita di rileggere le stesse istruzioni e log senza ridurre lo sforzo di ragionamento.
picture: drawn:reading
alt: Due barre per la stessa attività: chat e file riletti più volte rispetto a letti una sola volta
open: blog:does-mixdog-make-ai-dumber

title: Le statistiche di Mixdog sono aperte
text: Grazie a chi condivide dati in modo anonimo, pubblichiamo statistiche reali sul coding con IA per il bene comune.
picture: drawn:stats
alt: Piccoli tasselli di più persone che si uniscono per formare un unico grafico
open: site:stats
-->

Questo aggiornamento ricorda meglio quanto detto in precedenza quando si compattano chat lunghe, permette di risolvere in un colpo solo i problemi trovati da Doctor e corregge il progressivo rallentamento dell’app desktop dopo un uso prolungato.

### Nuove funzionalità

- **Risposta diretta nelle schede** — Aggiunta la possibilità di scrivere una risposta personale anche nelle schede di approvazione, comandi e segreti; valori come i token restano nella scheda, anche sul telefono, senza finire in chat.
- **Larghezza della conversazione** — Aggiunta la possibilità di scegliere Predefinito, Ampia o Larghezza piena per le conversazioni in Impostazioni → Tema (#711).
- **`localhost` sul telefono** — Aggiunta l’apertura diretta delle pagine `localhost` del PC nel pannello browser del telefono. Le pagine che il telefono non può mostrare continuano ad aprirsi come vista del browser del PC.
- **Formule in frasi e tabelle** — Aggiunta la visualizzazione di `$...$` come formule matematiche dentro frasi e tabelle. Prezzi come `$10` e variabili come `$PATH` restano testo normale (#712).
- **Ripara conversazioni danneggiate** — Aggiunto un avviso sopra il campo di input con «Ripara» per conservare tutto fino al punto danneggiato, o «Continua in una nuova sessione» quando non è riparabile (#702).
- **Doctor** — Aggiunti pulsanti di risoluzione per singolo problema e «Risolvi tutto» per i problemi risolvibili automaticamente dentro Doctor (aperto da «Esegui diagnostica» in Impostazioni → Sistema → Diagnostica).
- **Quota giornaliera dei modelli** — Aggiunta in Statistiche una curva che mostra come è cambiata giorno per giorno la quota dei cinque modelli più usati.
- **Tutorial** — La guida dopo l’onboarding su PC accompagna ora passo dopo passo tra le schermate principali, con «Visualizza di nuovo» in Impostazioni → Generale → Tutorial per riaprirla in qualsiasi momento.

### Modifiche

- Nelle conversazioni con un bot, quest’ultimo mostra ora in una scheda l’intero post, commento o messaggio e-mail che sta per inviare dal browser così puoi modificarlo prima; allegare file e accedere non chiedono più conferma.
- Sul telefono ora puoi aprire anche file di grandi dimensioni, riprodurre e scorrere i video durante il download e scaricare i file di Office in Visualizza nel formato originale.
- In Visualizza è ora possibile salvare i file nel formato originale, trascinare le immagini ingrandite per spostarsi e aprire le immagini molto alte alla larghezza del pannello.
- La vista del browser del PC sul telefono è ora più nitida e si muove in modo più fluido.
- Statistiche supporta ora intervalli personalizzati fino a 90 giorni, e Prestazioni elenca i modelli per livello di ragionamento.
- In Statistiche, il livello consigliato si basa ora sempre sugli ultimi 30 giorni e compare solo quando permette un chiaro risparmio sul limite.
- La pagina Sponsor in Impostazioni carica ora sponsor e collaboratori aggiornati, mostrando l’ultimo elenco quando sei offline.
- I comandi in background, come i server, non indicano più una conversazione come in corso, a meno che l’agente non li stia attendendo.
- Su Windows l’app rallenta ora di meno quando build o test impegnano l’intero processore.
- Risposte e conversazioni molto lunghe si aprono ora più velocemente, partendo dalla fine (#709).
- Pagine, video e Visualizza nascosti nell’app desktop entrano ora in pausa per usare meno memoria, mentre chiamate, registrazioni, audio in riproduzione e picture-in-picture continuano.
- L’icona dell’app non ha più il bordo argentato ed è ora più nitida alle dimensioni ridotte.
- I pulsanti sono stati rivisti: quelli in basso sul telefono condividono la larghezza, quelli di aggiunta negli elenchi usano un’icona più ed Elimina/Rimuovi usano testo rosso e un pulsante di conferma rosso pieno.
- I menu a discesa su PC si adattano ora alla larghezza del testo invece di estendersi per l’intera colonna, così la freccia resta accanto al testo.
- Su tablet e PC con schermo touch, i pulsanti visibili solo col mouse ora compaiono al tocco, come rimuovere un allegato o aprire e scartare file modificati; l’elenco dei branch in Controllo del codice sorgente ha un menu `⋯`.
- Il pulsante del modello su PC e telefono mostra ora «Connetti un provider» quando nessun provider è connesso. Premendolo si aprono le impostazioni Provider e, se Lead non ha ancora un modello, il primo scelto viene applicato subito.
- L’invio con un modello non più disponibile su PC e telefono apre ora il selettore dei modelli invece di fallire, mantenendo ciò che hai scritto.
- I messaggi provenienti da un’altra sessione o da un bot mostrano ora il nome del mittente come tag sopra il messaggio; toccalo per aprire quella conversazione.
- Immagini e video avviati insieme da un agente ora inviano un unico report quando sono tutti pronti, risparmiando token; ciascuno compare comunque appena pronto.
- La compattazione delle conversazioni ora ricorda di più dei messaggi precedenti nelle chat lunghe. Scegliere un modello più leggero come Maintainer aiuta a contenere i costi di compattazione.
- Le istruzioni predefinite e le descrizioni degli strumenti sono ora più brevi, per risparmiare token in ogni conversazione.
- In Visualizza sul telefono, toccare un’opzione ora la seleziona e toccarla di nuovo la deseleziona.
- La pagina di onboarding mostra ora per primi ChatGPT, Claude, Antigravity e Grok, tenendo gli altri compressi. Appena ne connetti uno, puoi scegliere subito lì il modello per le conversazioni.
- La pulizia automatica dei worktree ora rimuove anche quelli con modifiche non sottoposte a commit o commit non uniti: li salva prima e li ripristina esattamente com’erano quando riapri la conversazione.
- Su telefono o finestra stretta, premere «Fatto» dopo un passaggio affidato al browser riporta direttamente alla conversazione.
- Nella scheda di conferma del testo che un bot sta per inviare dal browser, quando il contenuto è troppo lungo ora indica quanti caratteri non sono mostrati.
- I bot possono ora rispondere o chiedere chiarimenti al bot che ha assegnato il lavoro, e il Limite di passaggi tra bot predefinito sale da 3 a 10. Il valore che hai impostato resta invariato (#553).

### Correzioni di bug

- Aggiornato Electron per risolvere una falla di sicurezza nota nella lettura di JSON (CVE-2026-143945).
- Risolto il problema per cui Mixdog si chiudeva da solo quando una pagina, come un popup di accesso, si chiudeva mentre un agente stava usando il browser dell’app (#676).
- Risolto il problema dei progetti su un’unità di rete mappata come `P:` salvati con il percorso `\\server`, che li rendeva introvabili e faceva fallire le build (#713).
- Risolto il problema per cui riavvii o arresti anomali durante il lavoro facevano perdere report di agenti o attività in background e interrompevano le risposte in attesa di un comando; ora viene segnalato il punto di interruzione della risposta e i report vengono consegnati al riavvio.
- Risolto il salto del punto di lettura all’apertura di una chat, alla chiusura delle chiamate agli strumenti, al caricamento delle immagini o durante lo streaming di una risposta.
- Risolto il problema per cui i rifiuti per limite di utilizzo causavano errori ripetuti o errati o bloccavano altri modelli; ora l’account o il modello interessato resta in pausa fino al ripristino del limite.
- Risolto l’errore delle risposte di Antigravity quando veniva inviato un messaggio mentre stava lavorando.
- Risolto il problema del terminale di una conversazione che si apriva in una cartella diversa dalla cartella di lavoro.
- Risolto il problema della vista del browser del PC sul telefono che passava da video a immagini fisse o mostrava la pagina precedente.
- Risolto il problema dei menu a discesa e dei pulsanti di menu sul telefono che si aprivano iniziando a scorrere anziché solo con un tocco (#717).
- Risolto il problema dei tocchi accidentali su telefoni, tablet e PC con schermo touch che attivavano pulsanti nascosti o annullavano un’attività di Studio in corso.
- Risolto il problema di alcuni piani mancanti in Statistiche e di alcune attività conteggiate due volte.
- Risolto il problema del selettore dei modelli che non mostrava né lasciava scegliere i modelli in Dirama sessione e si allargava per tutta la finestra scegliendo il modello di un agente.
- Risolto il problema delle immagini rifiutate da Dreamina che restavano in corso bloccando le successive; ora falliscono con il motivo di Dreamina e mettono brevemente in pausa le nuove richieste.
- Risolto il fallimento degli aggiornamenti quando la versione precedente si stava ancora chiudendo, incluso su Linux dopo un cambio dell’orologio di sistema e su server remoti occupati.
- Risolto il problema degli avvisi sopra il campo di input sul telefono, come il limite di utilizzo, che restavano staccati anziché appoggiati subito sopra.
- Risolto il problema dei messaggi inviati mentre un agente stava lavorando che non venivano salvati in memoria e delle conversazioni compattate o interrotte assenti nella ricerca delle conversazioni.
- Risolto il problema delle istruzioni modificate a conversazione avviata che non avevano effetto in quella conversazione.
- Risolto il problema delle pagine nel pannello laterale che sottraevano il focus al campo di input.
- Risolto il problema per cui la sostituzione di testo da parte di un agente in documenti o fogli di calcolo di grandi dimensioni richiedeva diversi minuti.
- Risolto il problema delle schede di conferma e-mail che non mostravano Copia nascosta (Ccn) e di Maiusc+clic per deselezionare un intervallo nella pulizia di Archiviazione che invece selezionava quell’intervallo (#722).
- Risolto il problema per cui eliminare pagine PDF, sostituire testo in Word o Excel ed esportare PDF con LibreOffice poteva alterare altri contenuti o file (#722).
- Risolto il problema per cui `mixdog exec` restava aperto fino a un’ora dopo la risposta quando un server avviato da esso era ancora in esecuzione; ora termina subito lasciando il server attivo.
- Risolto il problema per cui i programmi aperti da Mixdog si chiudevano da soli pochi minuti dopo su Windows, o alla chiusura o aggiornamento di Mixdog su Windows e Linux (#726).
- Risolto il problema per cui i programmi avviati da un comando già terminato si chiudevano e i server lasciati attivi da un agente si fermavano all’output successivo alla chiusura o all’aggiornamento di Mixdog; i comandi ancora in esecuzione vengono terminati come prima.
- Risolto il problema della finestra del PC o del telefono che si disconnetteva ripetutamente con più schede di approvazione in attesa.
- Risolto il problema della perdita della compattazione di una conversazione quando il salvataggio falliva brevemente nello stesso momento.
- Risolto il problema per cui `mixdog exec` lasciava talvolta cartelle temporanee.
- Risolto il progressivo rallentamento di digitazione, scorrimento e apertura delle chat nell’app desktop dopo un uso prolungato o dopo aver scorso molte immagini di Studio.
- Risolto il problema per cui la finestra dell’app desktop diventava improvvisamente bianca e si ricaricava dopo molti passaggi tra conversazioni con una pagina Visualizza aperta.
- Risolto il problema di una pianificazione o di un webhook avviato mentre un bot rispondeva che mostrava testo interno sopra il campo di input; ora compare col proprio nome e termina subito se annullato.
- Risolto il problema di una pianificazione o di un webhook in coda che veniva eseguito con autorizzazioni più ampie del previsto dopo un riavvio dell’app.
- Risolto il problema di un bot al lavoro che restava bloccato al Limite di passaggi tra bot anche dopo aver risposto nella conversazione che aveva assegnato l’attività; ora la tua risposta gli permette di proseguire (#728).
- Risolto il problema per cui un bot non riceveva mai indietro il risultato quando una pianificazione o un webhook gli faceva passare un lavoro a un altro bot (#529).
- Risolto il problema per cui approvare o unire nella scheda pull request poteva applicarsi a commit più recenti rispetto a quelli visibili sullo schermo.
- Risolto il problema per cui chiudere una scheda file non aperta dal riavvio la chiudeva senza chiedere delle modifiche non salvate oppure non salvava premendo «Salva».
- Risolto il problema per cui il testo scritto su una scheda o il punto di lettura andavano persi cambiando conversazione o riquadro diviso.

## v1.5.10 - 2026-12-28

<!-- release banner
title: Il tuo campo di input
text: Mostra solo i pulsanti e le informazioni che usi di più.
picture: drawn:composer
alt: Il riquadro Utilizzo trascinato nel campo di input
open: settings:composer

title: Pannelli flessibili
text: Tieni sott’occhio insieme pannelli come File e Utilizzo.
picture: drawn:panels
alt: Il pannello Terminale trascinato sotto il pannello File
open: panel:files

title: Modalità finestra separata
text: Dai a una chat o a un terminale una finestra dedicata, anche su un altro monitor.
picture: drawn:windows
alt: Una scheda di conversazione trascinata fuori dalla finestra principale in una propria finestra
open: window:conversation
-->

Questa versione ti permette di personalizzare il campo di input e il menu a sinistra su PC e telefono, aprire conversazioni e strumenti in modalità finestra separata e comprimere l’uso degli strumenti in una sola riga sopra la risposta.

### Nuove funzionalità

- **Vista della risposta** — Aggiunta la possibilità di scegliere «Completa» (predefinita) o «Concisa» in Impostazioni → Generale → Vista della risposta. Completa mantiene una riga di lavoro sopra ogni testo; Concisa mostra una sola riga sopra il testo più recente con ciò che sta accadendo ora. Premi una riga per aprire il lavoro sottostante.
- **Visualizzazione del ragionamento** — Aggiunta la possibilità di leggere il ragionamento di un modello quando il suo provider lo condivide. Mentre il modello pensa, la sua riga lo segnala con il tempo trascorso; premila per leggere il ragionamento.
- **Archiviazione** — Aggiunta la sezione Impostazioni → Archiviazione per vedere cosa occupa spazio, visualizzare in anteprima cosa verrà rimosso ed eliminare gli elementi uno per uno o con «Pulisci tutto». Anche i nuovi download e la generazione di immagini o video si mettono in pausa quando lo spazio libero su disco scarseggia.
- **Statistiche** — Aggiunta la finestra Statistiche per confrontare i modelli, gli abbonamenti e le estensioni utilizzati dagli utenti, oltre alle prestazioni dei modelli in una singola giornata o nel tempo. Si apre per chi sceglie di partecipare tramite un popup mostrato una sola volta; la partecipazione include gli ultimi 30 giorni. Vengono raccolti solo dati di utilizzo — mai informazioni personali né il contenuto di chat, codice o file — e i dati di tutti vengono aggregati per l’app e una pagina web pubblica. Puoi disattivarla in qualsiasi momento in Impostazioni → Generale; il numero di connessioni e la versione dell’app vengono conteggiati indipendentemente dalla partecipazione.
- **Layout del campo di input** — Aggiunti layout separati per il campo di input su PC e telefono, e per Nuova attività e chat. In Impostazioni → Campo di input, scegli tra Utilizzo, Contesto, Ora, Progetto, Altre conversazioni, PR, Risultati, Pianificazioni e Studio; ciascuno si apre subito sopra il campo di input.
- **Modalità finestra separata** — Aggiunte finestre separate per conversazioni, terminale, browser, Visualizza, Studio e Impostazioni, anche su un altro monitor. Trascina una scheda o il titolo di un pannello verso l’esterno per aprirlo e verso l’interno per riportarlo indietro; chiudere la finestra di un terminale staccato termina il terminale (#420).
- **Pannelli flessibili** — Aggiunta la possibilità di impilare, riordinare e staccare pannelli come File e Utilizzo tra pannelli laterali e riquadri divisi trascinandone le icone o i titoli.
- **Disposizione del menu a sinistra** — Aggiunta la possibilità di trascinare gli elementi del menu a sinistra nella schermata principale e «Utilizzo», sia su PC sia su telefono, per riordinarli, nasconderli sotto «Altro» e riportarli fuori. Con «Ripristina la disposizione predefinita» nel menu «Altro» puoi tornare alla disposizione iniziale.
- **Documenti Hangul** — Aggiunti lettura, compilazione di campi e celle di tabella, modifica del testo e salvataggio di file `.hwp` e `.hwpx`. Le copie di distribuzione sono di sola lettura; i file protetti da password o DRM non sono supportati (#463, #391).
- **Apertura dei collegamenti ai file** — Aggiunta la possibilità di scegliere se aprire i collegamenti ai file in Mixdog o nell’app predefinita. Scegli una volta e i collegamenti successivi si aprono subito lì; i file che potrebbero eseguire codice continuano a chiedere conferma.
- **File grandi e contenuti multimediali** — Aggiunta la lettura a parti di PDF oltre le 10 pagine, file di testo grandi e ZIP man mano che servono al modello. I modelli compatibili accettano anche audio e video sotto i 20 MB, e i telefoni possono ora inviare tutti i tipi di file che invia un PC (#538, #354).
- **Dirama da un messaggio** — Aggiunta la creazione di una nuova sessione a partire da qualsiasi messaggio con «Dirama da qui», escluse le chat dei bot e le stanze (#685, #698, thanks @aerosmissive-design).
- **Cita e copia** — Aggiunte le opzioni «Cita» e «Copia senza formattazione» nel menu del messaggio per citare un’intera risposta o copiare testo semplice.
- **Ragionamento automatico** — Aggiunta la valutazione della difficoltà della richiesta usando un modello collegato o il proprio indirizzo API come Modello di valutazione (#489).
- **Chat dei bot inattive** — Aggiunto il riepilogo anticipato delle chat dei bot inattive prima della risposta successiva tramite «Compatta in anticipo a riposo» in Impostazioni → Bot, attivo per impostazione predefinita.
- **Rimozione dei PC salvati** — Aggiunta l’opzione «Dimentica» per rimuovere i PC salvati dall’elenco dei PC sul telefono. Android nasconde le notifiche dei PC dimenticati; iPhone le mantiene silenziose e vuote nel Centro Notifiche (#687).

### Modifiche

- Quando un comando del terminale attende input (come `sudo`, password o `y/n`), compare ora sopra il campo di input una scheda che spiega cosa inserire e perché, così puoi rispondere subito. Se non è certo che attenda input, appare prima un avviso sopra il campo di input che puoi toccare per rispondere.
- Gli aggiornamenti che includono nuove funzionalità aprono ora una volta un piccolo popup con le novità principali.
- Popup, campi di testo, caselle di controllo e pulsanti condividono ora un aspetto uniforme su PC e telefono.
- Righe, schede ed elenchi di comandi mostrano ora nella tua lingua cosa fa il comando invece del comando grezzo. Le richieste di approvazione continuano a mostrare il comando originale.
- Le schede di approvazione chiedono ora in parole chiare e mostrano per primi il comando o il contenuto. Accanto a «Nega» e «Consenti una volta» compare al massimo un pulsante per mantenere il permesso, come «Consenti per questa conversazione», in base alla richiesta; nessuna azione irreversibile viene evidenziata.
- Le sessioni su PC si aprono ora per impostazione predefinita in «Scheda singola» per risparmiare memoria; puoi tornare a «Più schede» in Impostazioni → Schermo → Schede delle sessioni.
- Le conversazioni riaperte caricano prima i messaggi visibili, e l’app per telefono mostra subito l’ultima conversazione locale crittografata e l’elenco delle chat mentre si connette al PC.
- Per i comandi di lunga durata l’agente controlla di tanto in tanto e resta in silenzio quando non c’è nulla da segnalare. L’elenco in background mostra i comandi solo dopo 5 secondi. Al termine di un comando in background o di un agente, il risultato viene segnalato brevemente una sola volta nella conversazione per consumare meno quota.
- Output lunghi dei comandi, risultati di ricerca estesi e immagini meno recenti sono stati ottimizzati per consumare meno quota pur conservando errori e totali finali.
- Dopo la compattazione di una conversazione, i file e le skill su cui stavi lavorando vengono ricaricati automaticamente per continuare senza rileggere gli stessi contenuti. Anche l’attesa per il riepilogo di conversazioni lunghe è stata estesa fino a 10 minuti per ridurre le interruzioni durante la compattazione.
- Le conversazioni lunghe ora continuano a funzionare mentre viene scritto il loro riepilogo, invece di fermarsi ad attenderlo. Una conversazione vicina al limite stesso del modello può comunque attendere brevemente.
- In Contesto i valori dei token per sezione restano più vicini all’utilizzo effettivo ove supportato e non mostrano più un simbolo di approssimazione davanti ai numeri; inoltre sono stati perfezionati spaziatura e parte inferiore della finestra Contesto.
- L’etichetta degli importi calcolati a prezzo di listino è stata uniformata in tutta l’app come «Valore API».
- L’elenco Utilizzo e Impostazioni → Provider condividono ora lo stesso ordine personalizzato dei provider; trascina i nomi dei provider per riordinarli.
- La selezione automatica delle skill legge ora fino a 250 caratteri della descrizione di ciascuna skill anziché 100 (#570).
- Studio sul telefono è ora organizzato come una conversazione, con gli strumenti di dimensione, selezione e pulizia in alto, e mostra le immagini grandi nitide anziché sfocate.
- Il menu dei branch di «Nuova attività» ora include la casella «Nuovo worktree» così da creare un worktree con un nome leggibile di due parole — condiviso dalla conversazione e dai suoi agenti — solo se spuntata o richiesta, tenendo ripiegati i worktree inutilizzati.
- La pulizia dei worktree ora si basa sull’ultimo utilizzo della cartella, rimuove più worktree alla volta in Impostazioni → Worktree e salta quelli ancora in uso.
- Le risposte in streaming ora scorrono verso l’alto in modo fluido con le nuove parole che compaiono gradualmente, le animazioni ripetute come gli indicatori di caricamento scorrono senza scatti e le righe degli strumenti si aprono e si chiudono all’unisono.
- I messaggi mostrano ora l’orario di invio accanto ai pulsanti al passaggio del puntatore, e sempre sui telefoni.

### Correzioni di bug

- Risolta la lentezza durante la digitazione nel campo di input in vista divisa e mentre era in corso una risposta, inclusa la digitazione in coreano e giapponese.
- Risolto il problema per cui, durante un lavoro lungo, i passaggi completati non venivano spuntati nell’elenco «Da fare» man mano che terminavano e i passaggi completati da un agente potevano risultare ancora da svolgere; ora l’elenco segue l’avanzamento effettivo.
- Risolto il problema dell’indicatore di completamento dell’agente che scompariva e riappariva.
- Risolto il mancato avvio di Visualizza dopo che l’app era rimasta aperta a lungo.
- Risolti i ricordi di conversazioni eliminate che rimanevano, i valori sensibili esposti nell’output e il comportamento incoerente modificando ripetutamente documenti o usando schede del terminale condivise (#702).
- Risolto il problema per cui chiudere o aggiornare l’app eliminava i messaggi in attesa in coda e metteva in pausa un obiettivo attivo; ora entrambi proseguono dopo il riavvio (#705).
- Risolto il problema dei messaggi riportati nel campo di input che perdevano allegati con lo stesso nome o mescolavano dettagli dell’immagine nel testo.
- Risolto il problema per cui nelle conversazioni lunghe il pannello Modifiche mostrava «Questo file è troppo grande per essere visualizzato qui.» anche per file piccoli appena modificati.
- Risolta una voce 0.0% che compariva brevemente e scompariva nell’elenco Contesto lasciando uno spazio vuoto.
- Risolto il problema per cui elementi creati, modificati o eliminati in Bot, Progetti, Pianificazioni, Webhook o Skill sul telefono non comparivano sul PC (e viceversa) finché non si riapriva la vista; ora le modifiche appaiono subito.
- Risolti gli elenchi a discesa nel browser integrato che non si aprivano o non permettevano di selezionare voci, gli indirizzi `localhost` e IP digitati nella barra degli indirizzi che fallivano perché aperti in `https`, e lo schermo del telefono che andava a scatti su connessioni lente o manteneva la pagina precedente dopo il cambio scheda.
- Risolte le conversazioni che si bloccavano con un errore dopo aver cambiato provider, account o modello nel mezzo della chat.
- Risolto l’errore delle chiavi OpenAI API di organizzazioni non verificate con i modelli di ragionamento, e quello dei provider personalizzati sull’endpoint compatibile con OpenAI di Google non appena un modello Gemini usava uno strumento.
- Risolto il calcolo errato di alcuni importi di Valore API, tra cui ricerche web, input audio, modalità veloce, richieste lunghe di Grok Fast e immagini create con un abbonamento ChatGPT. Anche gli importi passati che la cronologia mostra errati, come ricerche web conteggiate due volte o una tariffa sbagliata, vengono corretti una sola volta.
- Risolti i tasti del terminale illeggibili nel tema chiaro sul telefono e il tema scuro non applicato al campo di input mobile.
- Risolto il salto della posizione di lettura ridimensionando la finestra, inviando un messaggio, all’avvio o al termine di uno strumento o alla fine di un turno, e il testo che continuava a scorrere dopo un leggero scorrimento verso l’alto durante una risposta.
- Risolto il taglio del lato destro dell’elenco delle sessioni in una finestra stretta.
- Risolto il blocco dei modelli Gemini su Google Antigravity fino a diversi giorni dopo il ripristino del limite di utilizzo (#700).
- Risolto il rifiuto del primo messaggio in Nuova attività come se non ci fosse alcun modello selezionato pur mostrandone uno quando nessun Modello principale era salvato.
- Risolto Claude Opus 5.6 che proponeva la modalità Fast non supportata; le richieste rifiutate per la modalità Fast ora riprovano a velocità standard (#696).
- Risolti gli spazi vuoti al posto del ramo o dei file sopra il campo di input sul telefono al ritorno nell’app; le letture interrotte da una perdita di connessione ora riprovano anziché mostrare errori.
- Risolto Visualizza su telefono che non si apriva mentre il PC calcolava le modifiche, copriva un altro pannello laterale aperto al termine di una risposta o non mostrava immagine né versione sulla scheda Visualizza nelle conversazioni mobili.
- Risolta l’impossibilità di cambiare «Vista Markdown predefinita» in Impostazioni → Generale sul telefono.
- Risolto il terminale posizionato in fondo che scorreva verso l’alto al variare delle dimensioni o dello zoom, e la sovrapposizione del testo digitato al percorso della cartella a inizio riga su Windows dopo aver spostato un terminale in uno spazio più stretto o averne ridimensionato la larghezza.
- Risolti i crash su Windows dopo un’elaborazione prolungata di immagini (#699) e la chiusura del processo in background quando Windows nega memoria per un nuovo thread.
- Risolti un crash all’avvio su macOS 15 nel processo in background e le risposte che ignoravano la lingua preferita di macOS, anche all’avvio dal Dock (#695).
- Risolti Pianificazioni che non mostrava il prossimo orario di esecuzione di una pianificazione appena salvata, gli orari dei commit nella cronologia di Controllo del codice sorgente mostrati sempre in inglese e le particelle coreane che non corrispondevano alla pronuncia del nome inglese precedente.
- Risolti i comandi `gh api` di sola lettura inviati in pipe a un altro programma che chiedevano l’approvazione per l’eliminazione (#697).
- Risolti i documenti Word creati da HTML che lasciavano un PDF di verifica nella stessa cartella e i documenti modificati salvati con un altro nome che vi lasciavano una copia di lavoro (#338).
- Risolto il mancato avvio degli agenti che lavorano in una copia separata del progetto quando non è possibile installarne le dipendenze.
- Risolto il problema degli agenti già terminati che bloccavano la rimozione dei worktree.
- Risolto il rallentamento del puntatore del mouse quando Computer Use era attivo e il processore era completamente carico.
- Risolto il tasso di hit della cache che mostrava 100% anche quando parte del prompt non proveniva dalla cache.
- Risolto il problema per cui, all’arrivo di un risultato in background, una risposta già completata veniva richiesta di nuovo o terminava con un punto isolato.
- Risolto il problema dei modelli nascosti in Gestione modelli che continuavano a comparire nei selettori di modello del pannello Workflow (#710, thanks @Clyde0909).
- Risolto il problema per cui l’approvazione successiva veniva annullata con un vecchio errore di archiviazione anche dopo il ripristino dell’archiviazione (#707, thanks @22nsuk).

## v1.5.9 - 2026-12-24

Questa versione ti consente di accedere ai siti web all’interno dell’app mentre un agente lavora, mantiene stabili chat e pannelli mentre arrivano i contenuti e apre le pagine grandi sul telefono in circa un secondo.

### Nuove funzionalità

- **Accesso all’interno dell’app** — Aggiunto l’accesso dal pannello browser dell’app quando un agente lo richiede: accedi nella pagina e premi Fatto per continuare, scegli un account salvato o inseriscine uno nella scheda, oppure completa dal telefono o per un PC connesso da remoto (#680).
- **Elenco messaggi** — Aggiunto un elenco accanto alle chat su desktop che mostra i tuoi messaggi. Fai clic su uno per raggiungerlo o premi `Alt+Up`/`Alt+Down` (`Cmd+Option+Up`/`Cmd+Option+Down` su macOS) (#600).
- **Nome per le nuove attività** — Aggiunta la possibilità di dare un nome a una Nuova attività prima del primo messaggio, dal menu della scheda o dall’intestazione su desktop e telefono (#671, #674, thanks @Lahai-Roi).
- **Modifiche all’harness tramite Mixy** — Aggiunto il supporto per chiedere a Mixy di leggere e modificare le istruzioni in Configurazione harness, oltre alle istruzioni e alla personalità di Mixy stesso (#673).
- **Elenchi modelli aggiornati in tempo reale** — Aggiunto l’aggiornamento automatico dell’elenco dei modelli, così i nuovi modelli compaiono nei selettori aperti senza riavviare.

### Modifiche

- Le sessioni di attività avviate da un bot rispondono una sola volta, dopo la conclusione di tutti i comandi in background per quella richiesta (#640, #681).
- L’elenco delle attività contiene ora solo i passaggi necessari alla richiesta corrente, fino a un massimo di 12.
- La creazione di immagini, video, voce e musica continua quando invii un altro messaggio; il risultato compare in chat al termine.
- Le pagine grandi e le visualizzazioni sul telefono mostrano subito l’inizio mentre caricano il resto (5 MB su 4 Mbps: ~0.5 s anziché 9 s).
- L’app per telefono apre subito la pagina salvata, mostra la conversazione prima dell’elenco delle chat e carica meno file per la prima schermata.
- L’app per telefono passa a una nuova versione solo quando tocchi Aggiorna, anziché ricaricarsi da sola.
- La visualizzazione dello schermo del PC o del browser integrato dal telefono resta aggiornata sulle connessioni lente e si interrompe quando esci.
- Approvazioni, digitazione e Ferma restano reattivi sul telefono durante il trasferimento di file grandi.
- Risposte lunghe, digitazione, cambio di chat e trascinamento dei divisori ridisegnano meno lo schermo per una resa più fluida.
- Le esecuzioni multi-agente usano meno tempo del processore ed evitano di ridisegnare ogni secondo intere conversazioni lunghe o gli elenchi di agenti e comandi.
- Dopo 30 secondi di inattività, lo stato della chat mostra «Sta ancora pensando» anziché «Nessuna nuova risposta».
- Le risposte senza strumenti mostrano solo l’orario e Copia. Rimosse anche le cornici di sfondo dai pulsanti icona in schede degli obiettivi, associazione telefono, porte del server e Studio.
- Quando «Accesso automatico» è disattivato, gli agenti chiedono prima anziché usare da soli gli account salvati.
- L’importazione automatica da Chrome non sovrascrive più gli accessi effettuati nell’app.
- «Accesso al PC», che gestisce le richieste dell’amministratore dal telefono, non può più essere attivato per la prima volta. I PC che lo hanno già attivo continuano a funzionare.
- Il pannello Utilizzo mostra per primo l’account in uso (#686).
- Le connessioni da telefono che si avviano tramite server di inoltro passano ora automaticamente a una connessione diretta non appena disponibile.
- Studio conta ora i lavori simultanei separatamente per ciascun provider: fino a 10 su Dreamina, 8 su OpenAI, Gemini, xAI e NanoGPT e 4 sugli altri.
- Nelle chat dei bot, Copia, Annulla, «Invia ora» e l’orario appaiono ora su una sola riga sotto il messaggio inviato, e il nome del dispositivo di invio è stato rimosso da tutte le conversazioni.
- Le conversazioni ridisegnano ora solo le righe che cambiano mentre arriva una risposta o gira uno strumento, così le conversazioni lunghe pesano meno sull’app.
- Le visualizzazioni in movimento vengono ora disegnate separatamente dalla finestra dell’app, così scrivere accanto a una di esse non va più a scatti.

### Correzioni di bug

- Chat, barra laterale, titoli delle schede, anteprime dei file, Modifiche e impostazioni saltavano all’arrivo dei contenuti o al ridimensionamento dei pannelli.
- Annullare e poi ripetere un’azione nell’editor di file corrompeva un file ricaricato dal disco con terminatori di riga diversi.
- Il testo nel campo del messaggio vibrava su e giù durante la digitazione in coreano (#679).
- L’utilizzo OAuth si bloccava durante il completamento dei costi mancanti e mostrava limiti dei provider obsoleti. Gli errori ora mostrano un messaggio con Riprova anziché restare bloccati sul caricamento.
- Il PC entrava in sospensione mentre era in corso un lavoro e la barra delle applicazioni non lampeggiava al termine di una risposta in background.
- Il browser integrato bloccava l’app sulle pagine con output continuo in console e andava in crash alla chiusura di una scheda o di un popup (#672, #676).
- Il selettore dell’host nella barra del titolo di macOS restava dietro ai pulsanti della finestra (#677).
- I telefoni pieghevoli aperti restavano nel layout da telefono e perdevano la barra laterale salvata (#670).
- Comparivano notifiche duplicate quando un’attività completava una richiesta proveniente da un’altra sessione (#675).
- I messaggi di avanzamento scritti tra una chiamata di strumento e l’altra su Claude Opus 5.5 e 5.6, così come le risposte ai messaggi inviati mentre Mixdog stava lavorando, restavano nascosti anziché comparire nella conversazione. Ora sono visibili durante il turno, al termine, quando si riapre la chat e quando si copia una risposta.
- I modelli citavano ripetutamente nelle loro risposte il promemoria automatico relativo all’elenco delle attività mentre lavoravano.
- Gli agenti esterni (ACP) si bloccavano su un messaggio inviato a fine turno e chiudevano le schede degli strumenti senza salvarle (#670).
- I comandi `gh` che commentano, revisionano, uniscono o eliminano su GitHub aggiravano i controlli di approvazione, anche se racchiusi tra virgolette o sequenze di escape (#670).
- Il salvataggio e la ricerca dei ricordi scadevano mentre il modello di memoria locale era occupato.
- Il nome di una chat impostato durante la prima risposta veniva sovrascritto dal titolo automatico (#670).
- La compattazione applicava un riepilogo obsoleto dopo l’inizio di un nuovo turno oppure falliva su un messaggio molto grande (#670).
- Il passaggio a un modello di riserva si bloccava quando un account aveva esaurito la quota e un altro era disconnesso (#670).
- L’annullamento di un comando in background risultava confermato prima che il comando terminasse davvero (#670).
- Le chiamate agli strumenti MCP scadevano su un PC occupato anche dopo l’arrivo della risposta.
- Gli obiettivi si fermavano invece di avanzare quando un comando in background terminava dopo un annullamento.
- Grafici e diagrammi apparivano vuoti nelle schede Visualizza sul telefono, e le pagine incorporate in un’altra pagina mostravano «Unauthorized.».
- Un’app per telefono obsoleta restava bloccata sulla schermata di caricamento.
- Al ritorno nell’app per telefono il caricamento era lento o la connessione ripartiva da capo mentre si aggiornava; ora recupera solo lo stato più recente e lo mostra molto prima.
- L’app desktop si bloccava brevemente quando il disco era lento.
- «In attesa di agenti» contava i messaggi successivi come agenti aggiuntivi o rimaneva dopo un riavvio. Risolti anche il ritorno a capo delle etichette di stato degli agenti e il lampeggiamento della barra di scorrimento del selettore modelli.
- Antigravity riempiva il disco con un nuovo file di sessione a ogni lettura dell’elenco modelli; i file residui vengono rimossi in background (#682).
- I modelli standard come GPT-6-Luna e GPT-6.1-Terra mancavano dall’elenco modelli di OpenAI API una volta rilasciate le rispettive versioni Healthcare (#683).
- Il processo in background si arrestava interrompendo tutte le attività in corso quando il disco era pieno. Se lo spazio si esaurisce durante il salvataggio, un file aperto nell’editor o una visualizzazione in corso di ripristino mantiene il contenuto precedente anziché danneggiarsi.
- La finestra «Ripristino necessario» compariva mentre l’app funzionava normalmente quando una pagina in Visualizza era lenta.
- I pulsanti Annulla e Invia ora sotto i messaggi in attesa non erano allineati. Risolto anche lo scatto della barra laterale del telefono in chiusura.
- Chiusa una falla che poteva consentire la lettura delle password salvate da un percorso esterno all’app.
- Google rifiutava l’accesso nel browser integrato.
- Alcuni accessi venivano omessi durante l’importazione da Chrome. Dopo l’aggiornamento, premi Importa una volta.
- Gli accessi salvati non venivano trovati per gli indirizzi che iniziano con `www.`.
- Mancavano le icone di siti come Google, Naver e Notion.
- Le immagini di anteprima di pagine web e visualizzazioni apparivano vuote.
- Su Android il primo tocco subito dopo l’apertura di un pannello laterale veniva ignorato.
- «Annullamento non confermato» rimaneva visibile dopo l’annullamento di un agente (#684).
- I pulsanti laterali del mouse premuti fuori dalla finestra cambiavano chat.
- Le pagine di visualizzazione nascoste consumavano memoria e risorse del PC; ora vengono scaricate dopo circa 10 secondi e tornano nello stesso punto mantenendo il testo digitato.
- All’avvio di una nuova chat un agente poteva non conoscere i file modificati nel repository.
- Nell’app per iPhone, toccare una notifica non apriva la relativa chat e i suoi pulsanti Consenti e Nega non facevano nulla.
- La compattazione automatica si disattivava durante attività lunghe di lettura e ricerca senza modifiche ai file.
- In Utilizzo, il valore stimato dell’1 % di un piano e il totale convertito da esso potevano risultare troppo bassi dopo un singolo piccolo passaggio; ora entrambi si basano sull’uso dell’intero periodo.
- `mixdog exec` terminava con la risposta precedente anziché attendere il completamento di un comando in background; la risposta successiva viene ora restituita come risposta finale.
- I percorsi Windows nelle risposte (come `C:\Users\me\.config`) perdevano barre rovesciate o non si aprivano al clic, incluse le cartelle con spazi.
- Per sicurezza, gli indirizzi di cartelle condivise (come `\\server\share`) nelle risposte non vengono più contattati automaticamente; si aprono solo quando ci fai clic sopra.
- Con uno stile chiaro su tema scuro, link, codice, stato e conteggio delle righe modificate erano difficili da leggere. Ora sono leggibili anche le etichette «Nuovo» e di versione sulle anteprime.
- Gli avvisi di attenzione ed errore non avevano uno sfondo sopra l’immagine dello stile. Con il tema chiaro, l’immagine dello stile compare ora anche su Windows 10, versioni meno recenti di Windows 11, macOS e Linux.
- La dettatura vocale nell’app Android non taglia più la fine della registrazione. Ora la registrazione inizia nell’istante in cui il dito tocca il pulsante, così la prima parola viene tagliata meno; la musica si mette in pausa durante la registrazione e, se arriva una chiamata o esci dall’app, quanto detto fino a quel momento viene comunque trascritto.
- In una finestra stretta o sul telefono, l’elenco dei comandi in esecuzione sopra il campo del messaggio mandava a capo i comandi lunghi su due righe facendo sovrapporre gli elementi vicini; ora ogni comando occupa una sola riga.
- Durante la compattazione di una conversazione, soprattutto per gli agenti che avevano letto molti file, i contenuti precedenti potevano scomparire senza scrivere un riepilogo.
- Subito dopo l’invio di un messaggio, o quando arrivava il resoconto di un sotto-agente mentre veniva scritta una risposta, la conversazione saliva e poi scendeva di nuovo.
- Una scheda di Studio aperta in background rallentava la digitazione e i clic, e la creazione delle miniature manteneva le immagini originali in memoria.
- Il terminale diventava vuoto dopo un ripristino della grafica; ora conserva il testo e continua a funzionare.
- `Ctrl+W` e `Ctrl+Q` chiudevano la conversazione aperta quando le schede delle sessioni erano impostate su «Scheda singola».
- Le risposte alle schede di domanda molto in alto in una conversazione lunga comparivano in ritardo anziché subito.
- Le righe di passaggio tra agenti comparivano nella posizione sbagliata dopo l’invio di un messaggio mentre un agente stava lavorando.
- I lavori su Dreamina fallivano quando non riusciva il download di un’immagine completata; ora la scaricano di nuovo senza un secondo addebito, indicano il motivo del rifiuto e supportano l’annullamento in blocco.
- La conversazione scendeva di colpo quando una risposta terminava o veniva interrotta, oppure quando un bot continuava con un altro messaggio.
- Le righe degli strumenti scomparivano e ricomparivano, facendo saltare la conversazione.
- Il contatore nelle righe degli strumenti vibrava su e giù ogni volta che veniva eseguito uno strumento.
- Link, tabelle e codice tornavano per un attimo testo semplice mentre arrivava una risposta.
- L’app si bloccava per un attimo all’apertura di una conversazione con una risposta lunga.
- Una pagina di accesso restava invariata dopo l’importazione degli accessi da Chrome; ora riapre la pagina a cui stavi andando.
- Terminali e comandi non si avviavano su Windows mentre era già in esecuzione PowerShell 7 del Microsoft Store (#689).
- L’obiettivo andava in pausa quando, durante un’attività, si inviava con «Invia ora» un messaggio in attesa (#691).
- Una sessione in attesa di un agente restava ferma invece di proseguire il lavoro quando l’agente aveva finito (#688).

## v1.5.8 - 2026-12-20

Il nuovo harness degli agenti di Mixdog consente di personalizzare tutti i suoi prompt nelle Impostazioni e riutilizza più testo per aumentare la percentuale di riscontri nella cache dei prompt.

### Nuove funzionalità

- **Prompt di sistema** — Aggiunta la sezione Impostazioni › Configurazione harness per modificare e riordinare le regole di sistema, aggiungere o eliminare le proprie, scegliere la lingua delle risposte e vedere l’anteprima del prompt completo.
- **Istruzioni per ruolo** — Aggiunti editor separati per le regole di Lead e bot e quelle dei sotto-agenti. Puoi modificare anche i prompt di Stile di output e Modalità di delega.
- **Istruzioni del modello** — Aggiunte regole per provider, modello, ruolo e lingua delle risposte, con un’anteprima dei modelli a cui si applicano.
- **Uso degli strumenti** — Aggiunti interruttori per i singoli strumenti in Configurazione harness. Per le nuove chat, scegli per tipo di sessione quali strumenti caricare subito o su richiesta.
- **Compattazione in background** — Aggiunto un interruttore in Impostazioni › Contesto › Compattazione. È attivo per impostazione predefinita e prepara un riepilogo prima che la conversazione raggiunga il limite.
- **Limiti visibili** — Aggiunto un menu nel pannello Utilizzo della barra laterale per nascondere singoli limiti per ciascun provider (#644).

### Modifiche

- I sotto-agenti Codex con lo stesso ruolo nella stessa conversazione possono riutilizzare lo stesso prefisso del prompt memorizzato nella cache.
- La selezione automatica mantiene il modello di riserva funzionante finché la sua cache dei prompt è utilizzabile, anche quando la quota del modello principale torna disponibile.
- La compattazione riutilizza i prompt nella cache per i riepiloghi in background, conserva le richieste recenti e i risultati delle verifiche e non mostra più l’avviso aggiuntivo in chat.
- In Workflow puoi modificare istruzioni e personalità degli agenti integrati insieme ai modelli. Per i file di istruzioni del progetto o della cartella personale, usa Impostazioni › Modo di lavorare.
- La configurazione iniziale propone di installare Git se necessario e mostra «Controllo…» anziché «Connesso» finché Mixdog non legge le credenziali di ciascun provider.
- La dettatura usa la tua lingua e il rilevamento vocale di Silero per distinguere le risposte brevi dai rumori di fondo. Su Android importa correttamente le registrazioni WAV.
- Il suggerimento del prossimo messaggio scompare quando scrivi e riappare quando svuoti il campo. Sul telefono, scorri verso destra sul campo per accettarlo.
- I suggerimenti occupano una riga, senza etichetta `Tab`. Non compaiono a inizio chat né dopo risposte fallite o interrotte. Mixdog scarta domande, elogi e proposte troppo lunghe.
- «Conferma le risposte alle domande» e «Suggerisci il prossimo messaggio» si trovano ora in Impostazioni › Generale anziché in Impostazioni › Schermo.
- «Sta pensando» scompare durante l’esecuzione di strumenti o quando appare un altro stato. Tempo e token appaiono dopo due secondi; il tempo di lavoro esclude l’attesa di risposte o approvazioni.
- La stima dei token in tempo reale include testo, argomenti degli strumenti e ragionamento, contando una sola volta le risposte rigenerate. Non diminuisce durante il turno e si azzera dopo la compattazione.
- Con molte chat aperte, Mixdog risparmia memoria scaricando la maggior parte delle chat non visualizzate dopo circa un minuto anziché dieci.
- Mixdog scrive meno su disco: salta elenchi di chat e cookie invariati, raggruppa gli aggiornamenti dell’indice di ricerca ed evita copie ripetute nel rilevamento delle modifiche.
- Utilizzo presenta tabelle semplificate su computer e telefono, un riepilogo 2×2 sul telefono e icone circolari dei provider nella barra laterale.
- Nelle chat sul telefono, lo scorrimento è più fluido senza sfocatura dello sfondo. I pulsanti dei messaggi sono più piccoli e i pannelli si chiudono dal punto di rilascio (#645).

### Correzioni di bug

- Doctor indicava come attivo il database della memoria arrestato o segnalava Git come assente senza verificarlo. Il terminale ora avvisa se è già in corso un controllo.
- Doctor apriva la pagina di impostazioni sbagliata per riparare i modelli locali. Ora apre quella del modello locale integrato.
- Il database della memoria non si avviava su Arch Linux o sui sistemi con impostazioni locali russe (#642, #643).
- Dopo un commit rimaneva uno spazio vuoto o scompariva il pulsante Git sopra il campo del messaggio.
- Le chiamate agli strumenti e i messaggi successivi apparivano prima del testo della risposta che li precedeva.
- Al termine dei passaggi in background appariva «Tool» anziché il nome del passaggio. Gli strumenti nascosti come le domande non mostrano più avvisi di completamento, nemmeno nelle chat esistenti.
- Se la generazione si interrompeva in anticipo, l’ultimo carattere del titolo della conversazione poteva risultare troncato. Mixdog ora prova il modello configurato successivo.
- Dopo la riconnessione o il ritorno in primo piano sul telefono, le risposte venivano riprodotte o si perdeva il punto di lettura. Ora la conversazione si aggiorna in una volta sola.
- Nelle risposte lunghe, Trova lasciava le corrispondenze fuori dallo schermo. Ora centra il testo trovato (#648).
- Il computer continuava a catturare lo schermo dopo la fine della condivisione remota (#660).
- L’invio dei messaggi dal telefono tramite il relay si bloccava quando il computer si riconnetteva (#659).
- Antigravity ACP rifiutava chiamate valide agli strumenti dopo un annullamento o una riconnessione (#615, #619, thanks @oneulddu).
- Antigravity si chiudeva mentre uno strumento era ancora in esecuzione in background (#616).
- Antigravity CLI salvava i token di accesso nel portachiavi di login di macOS anziché in file separati (#617).
- Alla ripresa, un avviso induceva il modello a credere che anche gli agenti Mixdog e le attività in background fossero stati riavviati insieme ad Antigravity (#620).
- Annulla non consentiva di rimuovere dalla coda di un agente occupato soltanto il messaggio selezionato (#579, thanks @22nsuk).
- Alla ripresa, i sotto-agenti caricavano tutti gli strumenti insieme anziché continuare a caricarli su richiesta (#581, thanks @jiisq).
- Dopo una risposta parziale, Riprova mostrava l’istruzione automatica di continuazione come se fosse un tuo messaggio.
- Nuove domande e richieste di approvazione catturavano il focus della tastiera o facevano scorrere la chat fino in fondo mentre leggevi messaggi precedenti.
- Le sessioni dei bot ignoravano le impostazioni del contesto del modello o le modifiche a `AGENT.md` e ad altre istruzioni (#638, #587).
- L’elenco dei webhook restava vuoto fino all’apertura di Progetti e le attività pianificate o avviate da webhook non restituivano i risultati al bot (#614, #629).
- I timeout della compattazione venivano segnalati come superamenti del limite di contesto (#583).
- In attesa del riepilogo in background, lo stato mostrava una frase casuale anziché «Compattazione della conversazione».
- L’indicatore di utilizzo del contesto oscillava dopo la compattazione.
- Se la richiesta di riepilogo in cache non era disponibile, la risposta si interrompeva con un errore di compattazione anziché riprovare senza cache (#661, thanks @Lahai-Roi).
- Su Windows i comandi potevano essere eseguiti e modificare file anche dopo la scadenza del tempo di avvio (#663, thanks @Lahai-Roi).
- Su Windows l’integrazione delle modifiche degli agenti isolati non riusciva nei progetti che tenevano traccia di collegamenti simbolici a file (#665, thanks @Lahai-Roi).
- Nell’app mobile le richieste in corso potevano non riuscire se si cambiava app proprio mentre cadeva la connessione (#667).
- Su tablet e pieghevoli aperti, Invio inviava il messaggio anziché andare a capo e Indietro chiudeva l’app anziché la schermata corrente (#668).

## v1.5.7 - 2026-12-17

Questa versione aggiunge la pulizia manuale e automatica dei checkpoint, rende più affidabili le conversazioni lunghe con Antigravity ACP e rimuove lo spazio in eccesso sopra la casella dei messaggi su mobile.

### Nuove funzionalità

- **Checkpoint del progetto** — Aggiunti l'utilizzo dello spazio di archiviazione e «Cancella tutti i checkpoint» in Impostazioni progetto › Checkpoint. La cancellazione dei checkpoint lascia intatti i file, le conversazioni e la cronologia Git (#589).
- **Pulizia automatica** — Aggiunta l'opzione «Pulisci i checkpoint quando le sessioni vengono eliminate automaticamente» in Impostazioni › Generale › Sessioni. È attiva per impostazione predefinita e conserva i checkpoint utilizzati da altre sessioni.

### Modifiche

- Modificati i nuovi profili affinché archivino le sessioni dopo 7 giorni di inattività e le eliminino 30 giorni dopo l'archiviazione. Le impostazioni esistenti restano invariate.
- Modificato `session` `send` nelle chat dei bot affinché accetti `notify: false`. Usalo per saltare l'avviso automatico di completamento quando l'altra sessione risponde direttamente (#590).
- Modificato il modo in cui gli agenti scelgono i modelli. Impostando solo lo sforzo di ragionamento vengono mantenuti il modello del ruolo e i relativi fallback. Indicando un modello viene usato esclusivamente quel modello.
- Modificato il runtime della memoria su Windows per includere una libreria `vector.dll` firmata (#602).

### Correzioni di bug

- Risolto il problema per cui Antigravity ACP contrassegnava un turno come completato quando il modello stampava chiamate agli strumenti e risultati senza eseguire effettivamente gli strumenti (#598).
- Risolto il problema per cui Antigravity ACP ritentava richieste troppo grandi dopo la compattazione o usava il limite di richiesta errato dopo un cambio modello (#599).
- Risolto il problema per cui Antigravity ACP segnalava una modifica riuscita allo sforzo di ragionamento quando il livello richiesto non aveva avuto effetto.
- Risolto il problema per cui la pulizia dei checkpoint interferiva con il lavoro in corso o rimuoveva dati ancora necessari per Annulla dopo un riavvio.
- Risolto il problema per cui gli agenti ignoravano silenziosamente una directory di lavoro in conflitto in un worktree gestito. Mixdog ora segnala il conflitto prima dell'avvio dell'agente (#569).
- Risolto il problema per cui un agente ripreso su un modello di fallback tornava brevemente al modello originale mentre la sua quota era ancora esaurita.
- Risolto il problema per cui la barra di stato si trovava troppo in alto rispetto alla casella dei messaggi su mobile e spostava la conversazione alla chiusura (#603, #610, thanks @Lahai-Roi).
- Risolto il problema per cui gli elementi nella barra laterale destra saltavano quando Contesto si aggiornava durante una risposta.
- Risolto il problema per cui i token OAuth di Anthropic appena rinnovati a volte andavano persi quando due processi salvavano le credenziali contemporaneamente (#604).
- Risolto il problema per cui il monitoraggio del cursore su Windows si interrompeva all'uscita dell'helper di input con privilegi elevati.
- Risolto un aggiornamento del relay che impediva agli utenti di connettersi da remoto all'app web (#597).

## v1.5.6 - 2026-12-16

Questa versione aggiunge il supporto multi-account per Antigravity ACP, introduce la modalità GPT-6.3 Persistent e rende più agevole navigare nelle conversazioni lunghe.

### Nuove funzionalità

- **Account Antigravity ACP** — Aggiunti più account Google, il monitoraggio dell'utilizzo per account e due modalità di cambio automatico: «Cambia al limite» e «Più margine prima» (#512).
- **Selezione dell'account** — Aggiunti la selezione dell'account per modello e i limiti di utilizzo per account. Quando un account fissato o selezionato manualmente raggiunge il limite, il lavoro si ferma lì invece di cambiare account.
- **Modalità GPT-6.3 Persistent** — Aggiunti il livello di ragionamento ∞ e `/persistent` per l'API OpenAI e i modelli idonei dell'abbonamento ChatGPT (#563).
- **Fallback automatico** — Aggiunto il passaggio automatico a un modello di fallback quando un agente ACP raggiunge la propria quota a metà attività. Anche le nuove sessioni usano il fallback fino al ripristino della quota (#510).
- **Gestione modelli** — Aggiunti preferiti e controlli di visibilità per i modelli ACP, oltre a quattro livelli di ragionamento per DeepSeek (#545, #532, thanks @Lahai-Roi).
- **Selezione del modello dell'agente** — Aggiunta la possibilità di indicare un modello in chat affinché l'agente continui a usarlo finché non ne chiedi un altro.
- **Ricerca nelle conversazioni e orari** — Aggiunto `Ctrl+F` (`Cmd+F` su macOS) per cercare nei messaggi caricati, insieme agli orari dei messaggi e ai pulsanti «Copia» su desktop e telefoni (#532, #546, #560, thanks @Lahai-Roi).
- **Menu di invio** — Aggiunti «Inserisci ora» ed «Esegui dopo questa attività» tenendo premuto o facendo clic con il tasto destro su Invia durante una risposta.
- **Temi colore** — Aggiunti 15 temi per modalità chiara e scura, oltre all'impostazione `reply-bold` per il colore del testo in grassetto nelle risposte (#561).
- **Link di sessione** — Aggiunto Copia › Link della sessione per aprire le conversazioni da altre app tramite `mixdog://session/<id>`, inclusa l'AppImage per Linux (#519).
- **Elementi visivi dei sotto-agenti** — Aggiunte schede nella conversazione principale per riaprire gli elementi visivi creati dai sotto-agenti.
- **Dettatura** — Aggiunti un vocabolario per nomi e termini specialistici, una forma d'onda sul pulsante Invia e un pulsante separato «Scarta registrazione» (#551).
- **Impostazioni via chat** — Aggiunti controlli in chat per notifiche, vocabolario di dettatura, vista iniziale, schede di sessione, suggerimenti per il messaggio successivo, scrollback del terminale e pulizia automatica.
- **Gestione attività** — Aggiunti pianificazioni cron personalizzate, pulizia automatica di comandi e agenti terminati e un'opzione per eseguire le skill solo su richiesta esplicita (#530, #547, #335, #534).
- **Generazione di media** — Aggiunti i controlli di upscaling per Dreamina CLI 1.5.2 e la generazione di immagini con sfondo trasparente tramite l'API Nano Banana 3.

### Modifiche

- Modificati gli agenti affinché usino Explore per le indagini ampie e leggano solo il contesto ancora mancante. Le ricerche estese mostrano ora un campione per file con i relativi numeri di riga.
- Rese più concise le istruzioni degli agenti, attivata la modifica basata sui numeri di riga sui modelli supportati ed estesa la cache dei prompt Claude di un'ora ai sotto-agenti.
- Modificati gli agenti affinché eseguano Git e `gh` dalla shell e gestiscano i worktree con `worktree`. Accedi a GitHub sul tuo PC con `gh auth login`.
- Modificata la corrispondenza degli strumenti negli hook: sostituisci `git` e `github` con `shell` o `worktree`. Disattivare Git nelle impostazioni non blocca i comandi Git o `gh` eseguiti nella shell.
- Regolati avvio e cambio sessione affinché le conversazioni si aprano prima e le chat lunghe e le viste inattive consumino meno memoria.
- Regolata a 15px la dimensione predefinita del testo nelle risposte e nel campo di input. Le risposte in streaming e le schede degli strumenti mantengono la posizione di lettura mentre crescono e mostrano il conteggio strumenti in tempo reale.
- Modificato il pannello laterale per separare l'elenco dei file dai singoli diff e chiedere conferma prima di aprire file in app esterne.
- Modificata la visualizzazione della velocità di output e separato l'utilizzo dei riepiloghi da quello della chat. `/doctor` ora controlla il modello e l'account correnti e segnala i controlli che non ha potuto eseguire.
- Modificati la generazione dei titoli di sessione e i controlli pianificati di Maintainer affinché passino al modello di fallback configurato quando il modello principale raggiunge la quota.
- Modificata la selezione media «Auto» affinché riutilizzi l'ultimo generatore usato per ciascun tipo di media, salvo che uno sia fissato. Se la rimozione dello sfondo fallisce, ricevi comunque l'immagine generata insieme al motivo.
- Regolati i trasferimenti su telefono per inviare i file più velocemente e riprendere i download e la riproduzione multimediale interrotti dopo la riconnessione.

### Correzioni di bug

- Risolto il problema per cui Annulla eliminava i file dopo una ridenominazione solo di maiuscole/minuscole in cartelle non sensibili alle maiuscole. Ora Annulla lascia il file intatto e ne spiega il motivo.
- Risolto il problema per cui le riprese pianificate manualmente non partivano con la ripresa automatica disattivata. Risolto anche il problema dei controlli su telefono che pianificavano, annullavano o proseguivano su un altro modello nella chat sbagliata.
- Risolto il problema per cui memoria e ricerca restavano non disponibili dopo un arresto imprevisto del loro database.
- Risolto il problema per cui l'analisi del codice non teneva conto delle modifiche non salvate nell'editor attivo dopo la riconnessione.
- Risolti blocchi dell'app, cambi sessione bloccati e schede che mostravano la conversazione precedente mentre erano in esecuzione più agenti (#564).
- Risolti spazi vuoti e perdita della posizione durante lo scorrimento rapido di chat lunghe. Risolto anche il campo di input che si ridimensionava in loop fino al crash dell'app (#536).
- Risolto il problema dei messaggi in coda nascosti dietro il campo di input e dei conteggi strumenti esistenti che sparivano all'arrivo di nuove chiamate.
- Risolto il problema degli agenti che continuavano a lavorare, annullavano domande o rispondevano due volte mentre attendevano la tua risposta o approvazione (#535).
- Risolto il problema delle risposte che apparivano completate mentre gli agenti in background erano ancora attivi. Risolto anche il rifiuto da parte dei bot delle tue istruzioni dirette durante i passaggi di consegne (#553).
- Risolto il problema dei sotto-agenti che inviavano rapporti duplicati e perdevano le immagini allegate ai messaggi inviati durante una risposta.
- Risolto il problema dei nuovi tentativi di Claude che bloccavano gli agenti dopo la compattazione. Risolto anche il fallimento della compattazione invece del cambio modello quando il modello di riepilogo raggiungeva la quota (#550).
- Risolta la perdita dei limiti di contesto personalizzati dopo un cambio modello. Risolto anche il blocco di altri modelli indipendenti sullo stesso account dovuto alla quota di un singolo modello (#562, #548).
- Risolto il problema per cui Antigravity perdeva i livelli di ragionamento salvati, mostrava modelli obsoleti dopo un cambio account e falliva l'installazione su Windows (#566).
- Risolto il problema per cui Antigravity azzerava la visualizzazione dell'utilizzo del contesto durante le chiamate agli strumenti e ometteva i messaggi recenti nel riassumere conversazioni lunghe.
- Risolto il problema per cui `gpt-6.3-astra` non accettava immagini con un abbonamento ChatGPT (#559).
- Risolti gli errori degli script Windows nei percorsi con spazi, il mancato avvio di `npm` nella configurazione dei worktree e i terminali aperti con dimensioni errate (#565).
- Risolto il problema dei lavori Dreamina in attesa infinita dietro richieste precedenti. Dopo un riavvio, Mixdog ora verifica i risultati dei lavori già pagati.
- Risolto il problema delle azioni del browser che fallivano dopo un cambio di pagina o usavano una vista obsoleta di una finestra di Chrome coperta. Risolto anche il cambio inatteso o la schermata vuota delle schede Visualize dopo una riconnessione (#531, #533, #554).
- Risolte le connessioni lente da telefono e l'interruzione della condivisione schermo del PC prima della comparsa del video. Risolti anche controlli sovrapposti, elenchi di Studio tagliati e miniature GIF e WebP mancanti (#557, #556, #552).

## v1.5.5 - 2026-12-09

Questa versione aggiunge la revisione di Goal in chat, rende più stabile lo scorrimento della trascrizione e risolve i problemi con le schede domanda in attesa e la rimozione dei worktree condivisi.

### Nuove funzionalità

- **Revisione di Goal in chat** — Aggiunto `revise` allo strumento `goal` affinché un agente possa modificare il Goal attivo quando glielo chiedi (#495, thanks @moooohung).

### Modifiche

- Modificato il modo in cui viene mostrata la trascrizione affinché la posizione di lettura resti più stabile durante lo scorrimento, il ridimensionamento della finestra o l'espansione delle righe di strumento.
- Modificati gli agenti ACP affinché continuino a rispondere automaticamente dopo aver raggiunto il limite di output e riprovino una volta in caso di rifiuto.
- Modificata la compattazione affinché tagli prima i risultati meno recenti di `read` e `grep` solo per le conversazioni che non rientrano nel contesto di alcun modello.
- Modificata la sezione Impostazioni › Gestione modelli affinché mostri uno stato di caricamento o di errore invece di zero mentre vengono caricati gli elenchi dei modelli.
- Regolati ricerca, esploratore, streaming e monitoraggio dello spazio di lavoro affinché utilizzino meno CPU e memoria.
- Modificati gli schermi touch affinché mostrino Copia e Annulla sotto il tuo messaggio come icone separate invece di un menu ⋯.
- Regolato lo spazio sotto il tuo messaggio affinché le icone Copia e Annulla non tocchino più la risposta sottostante.
- Modificato l'agente affinché risponda a un messaggio inviato a metà di un'attività prima di tornare ad attendere il lavoro in background.
- Modificata la compattazione affinché mantenga un indice dei file e delle ricerche esplorati di recente dall'agente, così da mantenere l'orientamento dopo la compattazione.
- Modificata la compattazione automatica affinché si fermi per il resto del turno con un avviso e chieda all'agente di concludere e rispondere con ciò che ha già quando si ripete tre volte senza alcuna modifica né risposta nel frattempo.
- Modificate le risposte nelle lingue diverse dall'inglese affinché mantengano i prestiti linguistici usati comunemente dai loro parlanti invece di sostituirli con parole native.

### Correzioni di bug

- Risolto il problema per cui una scheda domanda ancora in attesa di risposta si richiudeva come chiusa al termine del proprio turno (#523).
- Risolto il problema per cui un worktree condiviso da più sessioni in un'esecuzione precedente non poteva essere rimosso dopo che tutte le sessioni lo avevano lasciato (#526).
- Risolto il problema per cui una sessione ACP veniva sostituita da una nuova, con la conversazione riassunta, senza alcun avviso (#527).
- Risolto il problema per cui i provider che condividono un unico limite non conteggiavano l'utilizzo insieme e il limite 7D di Antigravity includeva i modelli Argon.
- Risolto il problema per cui una sessione di programmazione con esecuzioni di strumenti compresse saltava alla fine all'apertura e i pannelli dei sotto-agenti lampeggiavano prima di essere pronti.
- Risolto il problema per cui il nuovo tentativo di un'esecuzione pianificata o webhook non riuscita la trasformava in un normale messaggio digitato.
- Risolto il problema per cui i server MCP stdio che non riuscivano ad avviarsi o terminavano mostravano solo `transport closed` senza alcun motivo.
- Risolto il problema per cui le modifiche nei sottomoduli Git e in `.git/info/attributes` non raggiungevano lo spazio di lavoro.
- Risolto il problema per cui i suggerimenti per il messaggio successivo proponevano formattazione Markdown o avvisi dell'assistente.
- Risolto il problema per cui il pulsante di invio sui telefoni non raggiungeva il bordo destro del campo di input mentre un turno era in corso.
- Risolto il problema per cui sui telefoni il segno di spunta di lettura sotto un messaggio inviato si trovava lontano dal pulsante di copia.
- Risolto il problema per cui il limite di scambi di un bot con un altro agente non ripartiva da capo quando inviavi tu stesso un messaggio al bot (#529).
- Risolto il problema per cui la ripartizione del pannello Contesto sfarfallava ogni volta che il valore del contesto si aggiornava.
- Risolto il problema per cui la modalità scheda singola restava su Studio quando tornavi tramite il pulsante Sessioni e Indietro saltava la sessione appena visualizzata.
- Risolto il problema per cui una ricerca interrotta dal limite di tempo a volte non indicava il file in cui si era fermata.
- Risolto il problema per cui la chiusura a volte lasciava in esecuzione un processo di verifica CLI dell'agente.
- Risolto il problema per cui le sessioni saltavano o rimbalzavano passando da una categoria all'altra nella barra laterale Sessioni, così le righe ora scorrono in modo fluido senza spostare l'elenco mentre scorri.
- Risolto il problema per cui la trascrizione saltava o spostava il layout mentre una sessione terminava il caricamento.
- Risolto il problema per cui gli elenchi di modelli Dreamina si bloccavano o azzeravano i modelli già caricati durante il caricamento e i controlli del prezzo in crediti in Studio a volte caricavano all'infinito invece di andare in timeout.
- Risolto il problema per cui le sessioni ACP conteggiavano in modo errato l'utilizzo del contesto tra i passaggi degli strumenti e compattavano prima del limite configurato.
- Risolto il problema per cui la modifica di una pianificazione con un'espressione cron personalizzata la sostituiva con un'esecuzione giornaliera alle 09:00 al salvataggio (#530).
- Risolto il problema per cui una sessione ACP veniva sostituita e la sua conversazione riassunta dopo una modifica alle impostazioni o alle skill successiva a una compattazione manuale (#527).
- Risolto il problema per cui Riconnetti per Dreamina non eseguiva nuovamente l'accesso quando l'accesso salvato era scaduto.
- Risolto il problema per cui il campo di input, il dock laterale e il pannello Sessioni si spostavano mentre un riquadro passava a un'altra sessione.
- Risolto il problema per cui gli aggiornamenti automatici del runtime dei modelli locali restavano bloccati al 99% invece di passare al nuovo runtime se terminavano mentre si concludeva una richiesta di un modello locale, impedendo aggiornamenti manuali, installazioni e ripristini.
- Risolto il problema per cui i server MCP, i terminali e altri programmi su macOS a volte si bloccavano all'avvio quando ne venivano avviati diversi nello stesso momento.
- Risolto il problema per cui la memoria non riusciva ad avviarsi su Windows quando il sistema aveva riservato le porte che prova per prime.

## v1.5.4 - 2026-12-07

Questa versione aggiunge Annulla per riportare una conversazione e le relative modifiche ai file a un messaggio precedente, aggiunge il provider StepFun e risolve un arresto anomalo del demone su testo coreano e i salti della trascrizione.

### Nuove funzionalità

- **Annulla** — Aggiunta la voce Annulla nel menu di un messaggio inviato per riportare la conversazione a quel punto e ripristinare i file modificati in seguito (#485).
- **Ripristino forzato dei file modificati manualmente** — Aggiunta un'opzione per ripristinare i file modificati manualmente durante Annulla, con Riapplica per riportare indietro quelle modifiche.
- **Provider StepFun** — Aggiunto StepFun come provider con chiave API, con l'utilizzo di Step Plan mostrato sia per la regione globale sia per la Cina (#497, grazie a @moooohung).

### Modifiche

- Modificato il pulsante Compatta affinché riassuma sempre indipendentemente dalla lunghezza della conversazione, con ogni compattazione che invia una sola richiesta al modello.
- Modificati avvisi, toast e messaggi di errore affinché vengano mostrati nella tua lingua invece che in inglese grezzo, con il testo originale disponibile nei dettagli.
- Modificate le approvazioni del browser affinché compaiano solo quando un pulsante conferma un pagamento o un ordine, applicando la stessa regola su telefono e PC.
- Modificate le chiamate agli strumenti che hanno perso il risultato in un arresto anomalo affinché risultino come Interrotto invece di rimanere in esecuzione all'infinito (#484, grazie a @22nsuk).
- Modificato il pannello Sessioni affinché lasci spazio nelle finestre strette invece di coprire la conversazione.
- Modificati i documenti Office generati da HTML affinché le immagini di anteprima delle pagine non vengano salvate nella cartella del documento (#338).
- Rimosso il pulsante di riordino dalla barra delle sessioni, poiché l'elenco ora si riordina automaticamente.
- Regolati i pulsanti su un messaggio inviato perché stiano su una sola riga e migliorato il tempo di avvio dell'app.

### Correzioni di bug

- Risolto il problema per cui il demone andava in arresto anomalo e faceva perdere il lavoro di tutte le sessioni aperte quando l'agente di esplorazione gestiva testo coreano (#516, #517).
- Risolto il problema per cui la trascrizione saltava durante la generazione di una risposta, alla fine di un turno o all'espansione di una riga di strumento alla fine della conversazione.
- Risolto il problema per cui la cartella di un progetto restava bloccata dopo averne archiviato le sessioni e rimosso il progetto, richiedendo un riavvio per rinominarla (#518).
- Risolto il problema per cui le palette `@` e `/` non si aprivano dopo il primo messaggio di una nuova conversazione finché non si faceva di nuovo clic sul campo di input.
- Risolto il problema per cui Copia risposta copiava solo l'ultimo blocco di una risposta composta da più blocchi (#501).
- Risolto il problema per cui alcune conversazioni nelle stanze dei bot apparivano come una schermata vuota.
- Risolto il problema per cui le risposte dei bot Antigravity apparivano come messaggi vuoti nelle stanze di gruppo (#503).
- Risolto il problema per cui Mixy a volte scompariva dalla barra laterale dopo la compattazione della sua conversazione (#511).
- Risolto il problema per cui gli agenti Antigravity si avviavano lentamente su un disco rigido e fallivano con `it did not answer initialize within 60 s` dopo una compattazione (#500).
- Risolto il problema per cui il provider Gemini integrato limitava i modelli Gemini 4 a un contesto di 256.000 token invece della finestra segnalata dall'API (#505).
- Risolto il problema per cui l'altezza del pannello laterale non era regolabile quando era ancorato in basso (#514).
- Risolto il problema per cui l'elenco degli agenti mostrava Ultrafast dopo aver selezionato Fast in seguito a un cambio di account OpenAI (#515).
- Risolto il problema per cui `setup` restituiva `effortAuto: true` per modelli privi di ragionamento Auto, come Grok 4.7 e Gemini 4 Carbon (#504).
- Risolto il problema per cui `setup` non riusciva a creare, salvare o eliminare un workflow con l'errore `operation id is required` (#520).
- Risolto il problema per cui la creazione di una sessione in modalità `worktree` con lo strumento `session` falliva con `InvalidParams` (#509).
- Risolto il problema per cui `visualize open` di un sotto-agente segnalava il successo senza che apparisse alcuna scheda nel pannello laterale (#498).
- Risolto il problema per cui l'anteprima in Impostazioni › Schermo › Campo di input non corrispondeva al layout attuale (#507).
- Risolto il problema per cui il salvataggio di un modello per Explore mentre era disattivato non memorizzava nulla e un test non riuscito di un provider personalizzato mostrava l'errore due volte.
- Risolto il problema per cui l'aggiunta di un indirizzo di connettore non raggiungibile chiudeva silenziosamente la finestra di dialogo; ora il motivo viene mostrato prima di aggiungere qualsiasi elemento.
- Risolto il problema per cui l'elenco dei dispositivi connessi restava a 0 dopo l'approvazione di un dispositivo fino a una riconnessione (#490).
- Risolto il problema per cui le tabelle di utilizzo degli abbonamenti si scomponevano o scorrevano lateralmente su telefono e nelle finestre strette (#492).
- Corretto il problema per cui le anteprime non si riaprivano da una conversazione nell’app per telefono e i cambi o le chiusure di scheda fatti sul telefono non arrivavano al PC.
- Risolto il problema per cui il totale nella vista dettagliata Contesto non corrispondeva all'utilizzo misurato (#488).
- Risolto il problema per cui il valore del contesto aumentava subito dopo una compattazione nonostante la conversazione si fosse accorciata.
- Risolto il problema per cui un'immagine incollata veniva registrata con un nome file diverso dalla sua didascalia (#487).
- Risolto il problema per cui una chiave API o un segreto breve mascherava parole comuni nei messaggi di errore dei provider (#479).
- Risolto il problema per cui l'impostazione del numero massimo di token in uscita di un provider personalizzato non raggiungeva la richiesta e gli agenti non trovavano un provider con il nome che gli avevi assegnato.
- Risolto il problema per cui l'app non riusciva ad avviare un motore quando rimaneva un vecchio record di esecuzione (#478).

### Altro

- Aggiornato il runtime llama.cpp integrato per supportare Qwen4-35B-A3B (#491).
- Aggiornate le dipendenze interessate da avvisi di sicurezza, tra cui `dompurify`, `ws`, `electron` e `vite` (#470, #471, #472, #473, #474).

## v1.5.3 - 2026-12-03

Questa versione aggiunge il connettore Dreamina, amplia Studio con la modifica di immagini e video, aggiunge la citazione delle risposte con chat laterale e i suggerimenti per il messaggio successivo, e rinnova l'interfaccia mobile insieme all'isolamento di Antigravity, alla compattazione e all'affidabilità dei contenuti multimediali.

### Nuove funzionalità

- **Studio e strumento media ampliati** — Aggiunti modifica di immagini e video, viste Studio divise e bacheche galleria, avanzamento in tempo reale mantenuto tra i riavvii e azioni corrispondenti nello strumento `media`.
- **Connettore Dreamina** — Aggiunto Dreamina in Estensioni › Connettori per generare e modificare immagini, video e audio in Studio e nello strumento `media`.
- **Citazioni e chat laterale** — Aggiunto un menu di selezione delle risposte per citare passaggi come blocchi rimovibili o fare domande di approfondimento in una chat laterale `/btw` (#346).
- **Suggerimenti per il messaggio successivo** — Aggiunto un suggerimento opzionale nella casella del messaggio dopo le risposte in Impostazioni › Schermo › Conversazione, da accettare con Tab o la freccia destra (#443).
- **Webhook di Telegram** — Aggiunto un tipo di webhook `telegram` che verifica in autonomia la propria intestazione `X-Telegram-Bot-Api-Secret-Token` senza esporre il segreto alle esecuzioni (#464).
- **Incolla immagini dagli appunti su Android** — Aggiunta la possibilità di incollare immagini dagli appunti tramite la tastiera Android e il menu di aggiunta della casella del messaggio.

### Modifiche

- Modificati i menu su mobile, le Impostazioni, le schermate dei comandi e Studio per usare fogli inferiori, navigazione a due livelli nelle Impostazioni, palette a schermo intero e layout con area sicura.
- Modificate le conversazioni riprese affinché avviino il primo turno senza attendere la connessione dei server MCP; le chiamate ai server in fase di connessione attendono e riprovano correttamente.
- Modificate le sessioni di Antigravity affinché vengano eseguite in processi server isolati e preriscaldino un singolo server di riserva per le nuove attività, riducendo le attese all'avvio e i processi residui.
- Modificata la dettatura vocale per usare la cartella, i file e i termini recenti della sessione come contesto, filtrando al contempo i rumori non vocali e i loop ripetuti.
- Modificati i file locali troppo grandi affinché vengano allegati tramite percorso, così l'IA può leggerli direttamente dal disco invece di fallire con un errore di dimensione (#463).
- Modificati i conteggi dei token GPT nella vista Contesto affinché usino il vocabolario pubblicato del tokenizer e vengano mostrati come un unico conteggio combinato.
- Aggiunti i campi attivi `provider` e `model` della sessione ai payload dell'hook `PreToolUse` (#332).
- Regolati i layout desktop, le Impostazioni, le finestre di dialogo, l'editor dei percorsi, i menu dei modelli di Studio e le traduzioni in 11 lingue per schermi stretti più puliti e avvisi più chiari.

### Correzioni di bug

- Risolto il problema per cui le importazioni di password e cookie da Chrome 157+ su Windows fallivano con un unico errore generico di elevazione, aggiornando l'helper e separando i messaggi di errore di elevazione (#468).
- Risolto il problema per cui le approvazioni del browser apparivano anche come scheda strumento duplicata `approval requested by hook` e le approvazioni ACP esterne perdevano il nome dell'agente o le regole di consenso solo permanenti.
- Risolto il problema per cui i controlli di quota di Antigravity avviavano processi CLI in background quando inattivi; l'utilizzo ora interroga il server ufficiale in esecuzione solo mentre una sessione è attiva (#461).
- Risolto il problema per cui la compattazione ACP scartava le sessioni o perdeva i risultati degli strumenti in caso di errore; i riepiloghi ora vengono salvati in modo atomico e mantengono risultati degli strumenti più completi.
- Risolto il problema per cui la generazione di immagini con Gemini e i download multimediali fallivano con errori HTTP/2 e messaggi `fetch failed` poco chiari.
- Risolto il problema per cui le skill prive di un trigger `when_to_use` omettevano la propria descrizione e rimosso il limite di 80 skill nell'elenco (#459).
- Risolto il problema per cui l'elenco dei modelli ChatGPT restava indietro rispetto ai modelli rilasciati di recente.
- Risolto il problema per cui la trascrizione saltava durante il trascinamento della barra di scorrimento o la selezione del testo e veniva brevemente disegnata sopra uno spazio vuoto tornando a una sessione.
- Risolto il problema per cui lo scorrimento di trascrizioni con tabelle faceva crescere costantemente la memoria della pagina su desktop.
- Risolto il problema per cui le finestre che non rispondono o i renderer terminati dal sistema restavano vuoti, chiedendo ora di ricaricare e aggiungendo un'azione di ricarica dell'interfaccia nell'area di notifica di sistema.
- Risolto il problema per cui le pagine di visualizzazione restavano nascoste in attesa del tuo input e le immagini inserite tramite script non si caricavano nell'app del telefono.
- Risolto il problema per cui le Impostazioni sul telefono bloccavano il focus della tastiera invece di tornare indietro correttamente premendo Esc.
- Risolto il problema per cui l'avvio della memoria su Windows si bloccava per minuti quando il sistema operativo riserva porte nell'intervallo di scansione.
- Risolto il problema per cui i tag `<br>` provenienti dalla risposta di un modello finivano letteralmente nei titoli di sessione generati.
- Risolto il problema per cui le sessioni in Azione richiesta o Al lavoro non potevano essere trascinate in Preferiti o nelle cartelle di progetto nella barra laterale.
- Risolto il problema per cui il selettore dei modelli si apriva con il modello selezionato fuori dalla vista e il clic centrale faceva scorrere l'elenco.
- Risolto il problema per cui le anteprime dei file modificati dagli agenti fuori dalla cartella del progetto non si aprivano, e spostati gli avvisi di file mancante e anteprima non riuscita accanto al pannello.
- Risolto il problema per cui l'indicatore di digitazione nelle chat dei bot non seguiva l'ultima risposta del turno.
- Risolto il problema per cui gli agenti in fase di completamento mostravano brevemente uno stato `unknown` prima di stabilizzarsi.
- Risolto il problema per cui i pulsanti icona su mobile mantenevano bloccata l'evidenziazione al passaggio, il pulsante `+` del cassetto veniva tagliato sui telefoni stretti e le righe delle Impostazioni non andavano a capo.
- Risolto il problema per cui la palette dei comandi veniva tagliata sotto le finestre desktop strette e rimosso il pulsante di aggiornamento duplicato sopra gli account Antigravity ACP connessi.
- Risolto il problema per cui il superamento del budget degli allegati tagliava troppi allegati precedenti invece di ridurli ordinatamente a riferimenti.
- Risolto il problema per cui un elenco vuoto in Le mie skill ripeteva il pulsante di aggiunta invece di mostrare un messaggio di stato vuoto.
- Risolto il problema per cui le domande e i passaggi di Antigravity che si protraevano a lungo sembravano aver già ricevuto una risposta; la scheda ora rimane aperta finché non rispondi.
- Risolto il problema per cui le normali sessioni di programmazione richiedevano l'approvazione per ogni chiamata di strumento Antigravity non classificata.

## v1.5.2 - 2026-12-01

Questa versione condivide l'ordine della barra laterale Sessioni tra desktop e telefono e risolve i problemi della vista schermo sul telefono, dell'accesso a un connettore e di un elenco agenti vuoto.

### Modifiche

- Modificato l'ordine delle sezioni e delle cartelle di progetto nella barra laterale Sessioni affinché sia condiviso tra desktop e telefono; le sezioni possono ora essere spostate sopra o sotto i progetti (#426).

### Correzioni di bug

- Risolto il problema per cui la vista schermo di una scheda del browser sul telefono disconnetteva il desktop, impedendo alla vista di apparire (#445).
- Risolto il problema per cui l'accesso a connettori come Capacities veniva rifiutato con `invalid_scope` (#444).
- Risolto il problema per cui l'elenco Agenti in Workflow risultava vuoto quando le istruzioni degli agenti erano lunghe (#446).
- Risolto il problema per cui la rimozione di un chip di allegato comprimeva gli spazi ripetuti nel messaggio in fase di scrittura (#447, grazie a @22nsuk).
- Risolto il problema per cui una risposta di OpenAI veniva interrotta quando iniziava poco prima del limite di 60 minuti della connessione (#449).
- Risolto il problema per cui `/resume` nel terminale non apriva la chat scelta e la chiusura del terminale richiedeva più di 2,5 secondi (#452).
- Risolto il problema per cui le opzioni della barra Utilizzo, come la percentuale e il numero di posizioni, tornavano ai valori predefiniti dopo il riavvio dell'app desktop (#451).
- Risolto il problema per cui ogni ricerca web falliva quando veniva indirizzata ad Antigravity (#453).
- Risolto il problema per cui Antigravity mostrava «Nessun modello» per un account Google che dispone solo di modelli Gemini (#454).
- Risolto il problema per cui modelli dell'API OpenAI come GPT-6.2 Sol e GPT-6.2 Astra mancavano dall'elenco dei modelli (#457).
- Risolto il problema per cui un messaggio inviato dal telefono non veniva consegnato finché non si tornava nell'app se la si lasciava subito dopo l'invio (#427).
- Risolto il problema per cui il branch mostrato per un progetto su un Mac rimaneva su quello precedente dopo due cambi di branch in rapida successione.
- Risolto il problema per cui il pulsante del microfono scompariva dalla casella del messaggio, su desktop e telefono, dopo un aggiornamento per chi aveva installato la trascrizione vocale in precedenza.
- Risolto il problema per cui le modifiche di un turno mostravano un errore invece del diff per un file modificato fuori dalla cartella del progetto.
- Risolto il problema per cui un Mac si bloccava per decine di secondi quando più documenti Office venivano convertiti o visualizzati in anteprima contemporaneamente.
- Risolto il problema per cui lo stato dello strumento in esecuzione perdeva quanto segnalato da uno strumento all'avvio della chiamata di strumento successiva.
- Risolto il problema per cui l'app iOS non è stata aggiornata con 1.5.1; la build TestFlight ora corrisponde all'app Android.

## v1.5.1 - 2026-11-30

### Modifiche

- Gli errori ora mostrano un titolo breve e il passo successivo, con il testo originale in «Mostra dettagli»; gli stati transitori non vengono più mostrati come errori.
- Migliorate nel complesso l'efficienza e la frequenza di errore degli strumenti integrati.
- Ricerca di file e consultazione della struttura del codice più rapide nelle cartelle grandi.
- Aggiunta l'opzione «Mostra percentuale nella barra» nel menu Utilizzo; quando è attiva, la percentuale di utilizzo del periodo più lungo viene mostrata come numero sotto l'indicatore di ciascun provider nella barra (#441).
- Regolate le intestazioni nelle risposte perché siano più piccole e leggere, così che i titoli di sezione non sovrastino più il testo circostante.

### Correzioni di bug

- Risolto il problema per cui i riepiloghi delle conversazioni e la pulizia della memoria non riuscivano quando i provider sono collegati solo tramite accesso; le sessioni di Antigravity si fermavano al primo riepilogo (#429, #431).
- Risolto il problema per cui Shift+Enter durante l'immissione in coreano spostava l'ultimo carattere alla riga successiva e aggiungeva una riga vuota in più (#425).
- Risolto il problema per cui i comandi della shell bloccavano una sessione per decine di minuti su Windows quando PowerShell non si avviava; ora il limite di tempo della chiamata copre anche l'avvio e una versione installata di PowerShell 7 ha la precedenza rispetto alla versione dello Store (#428).
- Risolto il problema per cui l'interruttore Git e GitHub segnalava Git come mancante su Windows anche se il pannello Git lo aveva trovato; ora l'interruttore, l'elenco degli strumenti e il pannello cercano Git allo stesso modo (#424).
- Risolto il problema per cui le istruzioni successive a un agente che aveva visualizzato immagini venivano rifiutate con «0 of N images in this conversation are checked»; le immagini già verificate non vengono più ricontate e l'istruzione di un agente attende il termine della verifica (#432, #434).
- Risolto il problema per cui l'elenco dei modelli del profilo del bot non mostrava i modelli Antigravity dopo aver collegato Antigravity; ora l'elenco segue l'agente quando diventa pronto o viene scollegato (#433).
- Risolto il problema per cui il motore non si avviava dopo l'aggiornamento quando la cartella dati contiene una giunzione o un collegamento simbolico; le voci collegate ora vengono lasciate al loro posto (#416).
- Risolto il problema per cui i messaggi inviati mentre un'attività è in esecuzione comparivano fuori posto o non comparivano affatto (#417).
- Risolto il problema per cui le richieste di configurazione da una conversazione non raggiungevano l'app desktop o restavano a lungo in attesa senza risposta (#418).
- Risolto il problema per cui gli agenti ACP venivano installati e aggiornati all'avvio mentre la funzionalità era disattivata (#419).
- Risolto il problema per cui Antigravity risultava connesso prima del completamento dell'accesso a Gemini; un passaggio fallito ora mostra il motivo e l'opzione per riprovare (#423).
- Risolto il problema per cui Linux apriva una nuova connessione al portachiavi a ogni lettura di una chiave, causando ripetute richieste di sblocco (#412; grazie a @115dkk per #421).
- Risolto il problema per cui alcuni programmi della shell non riuscivano ad avviarsi su Windows (#415).
- Risolto il problema per cui l'embedding della memoria non veniva eseguito su Linux (#414).
- Risolto il problema per cui l'elenco dei modelli di Vertex AI non riusciva mai a caricarsi e i modelli Gemini rifiutavano il livello di sforzo `xhigh` (#413; grazie a @moooohung per #422).
- Risolto il problema per cui le sessioni bot ricevevano istruzioni di avanzamento destinate alle sessioni di programmazione (#410).
- Risolto il problema per cui tabelle larghe, intestazioni lunghe e link a file lunghi venivano tagliati al bordo della conversazione; ora le tabelle larghe scorrono orizzontalmente.
- Risolto il problema per cui l'app sul telefono restituiva un messaggio inviato come scaduto dopo il ritorno dal background.
- Risolto il problema per cui le sessioni archiviate oltre il periodo di conservazione non venivano rimosse mentre era in esecuzione un processo della shell.
- Risolto il problema per cui i server MCP lasciavano attivi i propri processi quando venivano arrestati.
- Risolto il problema per cui `mixdog exec` terminava con un codice di uscita e una registrazione diversi rispetto alla 1.4.5 quando veniva interrotto.
- Risolto il problema per cui l'app iOS non è stata aggiornata con 1.5.0; la build TestFlight ora corrisponde all'app Android.
- Risolto il problema per cui l'elenco dei modelli OpenCode Go risultava vuoto senza motivo; ora vengono elencati i modelli abilitati nella console OpenCode e, quando non ne è disponibile alcuno, l'app indica cosa fare (#436).
- Risolto il problema per cui la memoria non si avviava sugli account Windows il cui nome utente contiene caratteri non inglesi (#437).
- Risolto il problema per cui gli altri agenti sullo stesso server venivano disconnessi con «The agent's session was closed.» quando un agente impiegava molto tempo ad aprirsi.
- Risolto il problema per cui gli agenti Antigravity consumavano sempre più memoria nel corso di una sessione lunga.
- Risolto il problema per cui gli agenti Antigravity compattavano ripetutamente la conversazione nelle attività lunghe senza mai concluderle.
- Risolto il problema per cui gli agenti venivano segnalati come completati mentre il loro lavoro era ancora in corso; il report ora indica cosa è ancora in esecuzione.
- Risolto il problema per cui numeri e parole brevi nelle conversazioni venivano nascosti dopo aver inserito un codice di accesso del dispositivo.
- Risolto il problema per cui lo strumento memoria poteva eliminare tutte le memorie salvate a fronte di una richiesta malformata.
- Risolto il problema per cui l'uso della memoria dell'app cresceva bruscamente man mano che la cronologia sullo schermo diventava lunga.
- Risolto il problema per cui un agente arrestato con «Compact failed.» continuava a fallire ogni volta che veniva avviato con lo stesso tag; ora si avvia in una nuova sessione e l'errore ne indica la causa (#435).
- Risolto il problema per cui le pianificazioni non venivano eseguite all'orario previsto e venivano saltate silenziosamente dopo una regolazione automatica dell'orologio del PC; ora le esecuzioni saltate vengono registrate.
- Risolto il problema per cui la conversazione smetteva di seguire una risposta in corso al minimo tocco della rotellina del mouse o del trackpad; ora smette di seguirla solo quando si scorre verso l'alto.
- Risolto il problema per cui si apriva da sola una pagina di accesso Google nel browser durante gli aggiornamenti dell'utilizzo di Antigravity, ad esempio dopo il risveglio del PC dalla sospensione (#442).
- Risolto il problema per cui l'accesso ad Antigravity restava fermo su «In attesa…» senza link né pagina del browser su alcuni PC Windows; ora mostra il passaggio corrente e il motivo dell'errore (#440).
- Risolto il problema per cui Computer Use faceva clic nel punto sbagliato con i modelli Gemini.
- Risolto il problema per cui le sessioni Antigravity riepilogavano di nuovo la conversazione al turno successivo a una compattazione e la velocità dei token mostrava valori impossibili.
- Risolto il problema per cui le righe della conversazione sfarfallavano o si spostavano mentre un agente è al lavoro: schede degli strumenti che lampeggiavano, schede di domanda che saltavano dopo la risposta (anche da un altro dispositivo) e righe di attesa duplicate.
- Risolto il problema per cui un turno in attesa di un comando della shell o di un'attività non si accorgeva che un altro agente aveva terminato; ora l'attesa termina all'arrivo del risultato, come nella 1.4.5.


## v1.5.0 - 2026-11-28

Ciao a tutti quelli che amano Mixdog. Sono Plankton, il maintainer di Mixdog.

Prima di tutto, mi dispiace davvero che questo aggiornamento sia arrivato molto più tardi del previsto. Grazie di cuore per aver aspettato così a lungo.

In Mixdog 1.5.0 ho ricostruito il motore in Rust. È stato un grande passaggio fatto pensando al futuro a lungo termine di Mixdog. Di conseguenza, il motore usa molta meno memoria, gestisce meglio più sessioni e agenti contemporaneamente e funziona in modo più veloce e stabile.

Con il recente aumento delle sospensioni degli account Antigravity, ho introdotto Antigravity ACP, che si collega al server ACP ufficiale di Google. Questo metodo passa attraverso il server ufficiale ed è noto per comportare un rischio di sospensione più basso rispetto al precedente. D'ora in poi, usa Antigravity installando e collegando Antigravity ACP in Impostazioni › Provider › Antigravity ACP.

Subito dopo la transizione potrebbero rimanere ancora alcuni errori, ma da ora tornerò a rispondere e a risolverli subito, come prima. Mi impegnerò a fondo per mostrarti Mixdog migliorare rapidamente.

Al primo avvio dopo l'aggiornamento, i tuoi dati esistenti verranno convertiti nel nuovo formato e verrà mostrato l'avanzamento. Se hai molti dati, l'operazione potrebbe richiedere un po' di tempo, quindi per favore non chiudere l'app finché non è terminata.

Se riscontri qualsiasi problema, fammelo sapere su [GitHub Issues](https://github.com/tribgames/mixdog/issues) oppure nell'app tramite Impostazioni › Informazioni › Invia feedback. Tieni presente che, una volta che 1.5.0 è stato eseguito su una cartella dei dati, 1.4.5 non può più aprirla. Se pensi che potresti tornare a 1.4.5, copia la tua cartella dei dati (`~/.mixdog/data`, oppure `C:\Users\<username>\.mixdog\data` su Windows) prima di aggiornare. Per tornare indietro, reinstalla 1.4.5 e sostituisci la cartella dei dati con quella copia.

Ancora una volta, grazie di cuore a tutti quelli che tengono a Mixdog e lo hanno aspettato.

### Nuove funzionalità

- **Antigravity ACP** — Aggiunta una scheda Antigravity ACP in Impostazioni › Provider per installare, accedere e uscire, con i relativi modelli e livelli di sforzo nel selettore dei modelli.
- **Pannello sessione** — Aggiunte le sezioni per obiettivo, cose da fare, agenti, contesto, modifiche e output, con una scheda Agenti che raggruppa gli agenti per ruolo e modello e li filtra per stato.
- **Schede file nel pannello laterale** — Aggiunte schede file al pannello laterale che mantengono le modifiche non salvate quando ci si sposta tra una scheda e l'altra.
- **Proxy di rete** — Aggiunte le modalità proxy di sistema, `http`/`https`/`socks5` personalizzato e disattivato con un test della connessione in Impostazioni › Sistema › Proxy di rete (#317).
- **Nuove sessioni da qualsiasi sessione** — Aggiunta la possibilità di avviare una nuova sessione indipendente da qualsiasi sessione, non solo da una chat con un bot (#336).
- **Elenco modelli Vertex AI** — Aggiunti all'elenco i modelli offerti dai publisher di Vertex AI, così i nuovi modelli Gemini e Claude compaiono senza aggiornare l'app (#363).

### Modifiche

- Modificato il cambio sessione per mostrare subito la conversazione e far sì che le conversazioni lunghe carichino solo la parte visibile.
- Modificata la connessione remota dal telefono per avviare subito la connessione diretta al PC all'apertura, e aggiunti percorsi di inoltro TCP e TLS per le reti che bloccano UDP.
- Modificate le catene di fallback per accettare due modelli dello stesso provider e per mostrare in ogni riga come accede il relativo percorso (#367, #340).
- Modificata la sezione Recenti nella barra laterale per accettare il trascinamento: un preferito rilasciato lì viene rimosso dai preferiti e una sessione di progetto lascia il proprio progetto (#395).
- Modificate le azioni del browser per provare prima le sessioni esistenti e gli accessi salvati, delegando solo password, carte, codici o verifiche d'identità.
- Modificata l'app Android per mostrare una schermata di riconnessione, riconnettersi automaticamente al ritorno della rete o alla riapertura dell'app e offrire "Scegli un altro PC".
- Modificata la rimozione dei worktree per eliminare un branch solo quando è stato creato da Mixdog e git lo considera unito.

### Correzioni di bug

- Risolto il rallentamento o il blocco dell'app con molte sessioni aperte (#316).
- Risolto il problema per cui il telefono non riusciva a connettersi direttamente al PC da reti esterne e passava sempre attraverso il server di inoltro.
- Risolto il problema per cui i clic di Computer Use mancavano i bersagli su schermi HiDPI e il proprio input metteva in pausa tutti gli agenti invece del solo agente interrotto (#323).
- Risolto il problema per cui worker e sotto-agenti attivi venivano mostrati come bloccati (#319).
- Risolto il problema per cui le date di scadenza dei ticket di ripristino venivano tagliate nel popup di utilizzo (#324).
- Risolto il problema per cui il testo della riga di stato in tempo reale si sovrapponeva nelle finestre strette (#326).
- Risolto lo sfarfallio della cornice della finestra al cambio di focus su Windows.
- Risolto il problema per cui il disco pieno arrestava il servizio in background.
- Risolto il problema per cui `/stop` segnalava come "Impossibile interrompere" i processi della shell già terminati.
- Risolto il problema per cui l'app sul telefono apriva in ritardo i pannelli laterali, si disconnetteva dopo una singola conferma mancata e si bloccava durante l'avvio dell'input vocale.
- Risolto il problema per cui la scheda di una sessione archiviata non si chiudeva (#352).
- Risolto il problema per cui i pulsanti della finestra di dialogo delle skin venivano spinti fuori dalla vista (#384).
- Risolto il problema per cui il pulsante di archiviazione compariva in una posizione diversa su ciascuna riga di sessione (#357).
- Risolto il problema per cui i dispositivi HID scelti nel browser integrato non riuscivano a connettersi e non mostravano i nomi dei dispositivi (#313, #314).
- Risolto il problema per cui l'elenco Sessioni mostrava righe vuote o saltava in cima tornando da un altro menu (#315).
- Risolto il problema per cui le formule matematiche mostravano brevemente un errore durante lo streaming.
- Risolto il problema per cui l'app restava vuota quando il motore non riusciva ad avviarsi; ora compare una scheda di errore di avvio.

## v1.4.5 - 2026-11-03

Questa versione velocizza le conversazioni Claude in corso, organizza il pannello Sessioni per progetto e branch e introduce le bacheche di Studio, insieme a miglioramenti della stabilità per il lavoro parallelo.

### Nuove funzionalità

- **Bacheche di Studio** — Raggruppa le creazioni di Studio in bacheche dal menu del campo di input ed esplora i lavori passati con la ricerca dalla barra laterale sinistra.
- **Progetti in Sessioni** — Raggruppa le sessioni per progetto nel pannello Sessioni, con sottocategorie per ciascun branch quando un progetto ne ha più di uno.
- **Impostazione schermata iniziale** — Scegli nelle impostazioni cosa aprire in una nuova finestra desktop, avviando per impostazione predefinita una sessione senza progetto senza accumulare schede vuote (#312).
- **Risposte di Claude più rapide** — Le conversazioni Claude in corso ora inviano solo i nuovi messaggi dopo il turno iniziale, accelerando le risposte e ricorrendo a una richiesta completa se necessario.
- **Dispositivi HID nel browser integrato** — I siti web nel browser integrato possono ora connettersi all'hardware HID selezionato (#250).
- **Azioni sulla pagina in Visualize** — Gli agenti possono ora fare clic, digitare e scorrere all'interno delle pagine HTML aperte in Visualize per verificare direttamente le interfacce.

### Modifiche

- Modificato il pannello Sessioni per avviare attività con un pulsante + nell'intestazione e mostrare i bot come righe con il rispettivo stato.
- Modificato il Log richieste per mostrare le durate in secondi, i modelli richiesti e rispondenti per le richieste sostituite (#306) e i prezzi di listino dell'API per gli abbonamenti.
- Modificate le notifiche in alto a destra per segnalare installazioni, aggiornamenti dell'app, pause per limite di utilizzo, accessi scaduti e conversazioni non salvate.
- Modificate le liste di cose da fare per tracciare attività in sospeso, in corso, completate e scartate, evitando che un passaggio bloccato renda rosso l'anello di avanzamento.
- Ottimizzati i pannelli laterali e la galleria di Studio per condividere spaziatura coerente, stili di stato vuoto e sfumature ai bordi superiore e inferiore.

### Correzioni di bug

- Risolti blocchi, rallentamenti o arresti anomali dell'app dovuti a picchi di memoria durante operazioni gravose come la ricerca nel codice (#308).
- Risolto un problema per cui l'installazione di un aggiornamento dell'app interrompeva attività ancora in esecuzione (#308).
- Risolto un problema per cui Claude ignorava un messaggio inviato dopo un turno terminato senza risposta, scambiandolo per l'output di uno strumento.
- Risolto il problema per cui i controlli dei worktree in background richiedevano due minuti su Windows dopo ogni avvio dell'app.
- Risolto il problema degli aggiornamenti dei plugin che si completavano silenziosamente senza mostrare alcun avviso (#307).
- Risolto il problema dei popover di contesto coperti sugli schermi mobili (#309) e dei timestamp lunghi che fuoriuscivano dalla colonna nel Log richieste (#310).
- Risolto il problema per cui premendo `F2` nel campo di input della sessione non veniva rinominata la sessione attiva.
- Risolto il problema dei conteggi di ricerca che mostravano percorsi assoluti anziché relativi nelle cartelle con numeri e trattini nel nome (#304).

## v1.4.4 - 2026-11-02

Aggiunta la scheda Log richieste in Utilizzo, pannelli laterali in tempo reale per i sotto-agenti, cronologia di navigazione delle sessioni e opzioni avanzate per i provider personalizzati.

### Nuove funzionalità

- **Log richieste** — Aggiunta una scheda Log richieste in Utilizzo che filtra per periodo, stato e modello, mostrando token, costo, durata e stato (#300).
- **Pannello laterale dei sotto-agenti** — Aggiunta l'apertura dei sotto-agenti dalla finestra Agenti o dall'elenco del campo di input; si chiude con `Ctrl+B` e mantiene leggibili le sessioni terminate.
- **Navigazione tra sessioni** — Aggiunta la navigazione avanti e indietro nella cronologia di sessioni e posizioni dell'editor con `Ctrl/Cmd+[` / `]`, `Alt+Left`/`Right` e pulsanti laterali del mouse (#289).
- **Opzioni provider personalizzati** — Aggiunti parametri JSON avanzati, intestazioni HTTP personalizzate e strategie di routing OpenRouter (Auto, Price, Speed, Latency) in Impostazioni → Modelli (#231).
- **Scorciatoie di zoom interfaccia** — Aggiunta la regolazione dello zoom dell'interfaccia dall'85% al 150% a passi del 5% con `Ctrl/Cmd+=`, `Ctrl/Cmd+-` e `Ctrl/Cmd+0` (#286).

### Modifiche

- Ottimizzato Computer Use per trasmettere i delta degli elementi, riutilizzare l'OCR e inviare scorrimento e combinazioni di tasti in background alle finestre Mixdog senza sottrarre il focus.
- Modificata Mixy per rispondere direttamente a ciò che può risolvere da sola, passare il lavoro a un altro bot solo se nominato o se ne continua l'attività, e usare altrimenti sotto-agenti.
- Sincronizzate le domande delle sessioni delegate tra le chat, completando entrambe le schede simultaneamente in caso di risposta, chiusura o timeout.
- Modificata la gestione della memoria per salvare automaticamente le preferenze esplicite e richiedere conferma per voci proposte dall'agente o con ambito ambiguo.
- Modificata la mascotte del bot desktop per comparire solo quando attivata esplicitamente nelle impostazioni.
- Modificata la pagina Bot per nascondere il gruppo Agenti per impostazione predefinita; si attiva dal menu ⋯ della pagina e le scelte precedenti restano valide.
- Modificata la lista di cose da fare sopra il campo di input per facilitarne la lettura: la nota di ciascun elemento si trova ora su una riga dedicata sottostante.

### Correzioni di bug

- Corrette le schede di completamento e le righe di avanzamento duplicate nelle catene di passaggio, mostrando una sola scheda e una sola riga di avanzamento per risposta.
- Corretto il problema delle esecuzioni in background (ciclo di memoria, ricerca web) che mostravano il prompt come nome sessione nel Log richieste; ora mostrano la loro azione con l'etichetta Interno.
- Risolto un errore per cui Explore non riusciva ad avviarsi se configurato solo con un provider di modelli OAuth (#301).
- Risolto il fallimento delle attività avviate all'esterno dei repository Git quando l'impostazione predefinita dei worktree era attiva (#297).
- Risolto un problema per cui la rimozione di un plugin poteva eliminare file esterni tramite collegamenti interni alla cartella, e risolti i blocchi `EPERM` su Windows durante gli aggiornamenti (#296).
- Risolto un problema per cui le pianificazioni e i webhook dei bot archiviati si attivavano da disabilitati o non venivano riattivati al ripristino.
- Corretto lo stato dei comandi di terminale silenziosi in background che apparivano corretti pur essendo bloccati oltre la soglia di avanzamento.
- Risolto il blocco anomalo del browser integrato quando un iframe veniva rimosso durante l'esecuzione di un comando attivo.
- Risolto il problema per cui Computer Use rifiutava le azioni successive dopo l'immissione di testo o non rilasciava i tasti del mouse durante gli arresti di emergenza.
- Risolto il problema per cui una sessione eliminata definitivamente ricompariva se l'app veniva chiusa subito dopo.

## v1.4.3 - 2026-10-31

Aggiunte le impostazioni per i Worktree e la pulizia dei branch, sostituite le attività dei Goal con le liste di cose da fare della sessione e introdotti stili personalizzabili del campo di input.

### Nuove funzionalità

- **Impostazioni Worktree** — Aggiunta la schermata Impostazioni → Worktree con spazio occupato, azioni per aprire ed eliminare, e pulizia automatica dopo 15 worktree o 30 giorni di inattività.
- **Azioni per i branch dei worktree** — Aggiunte le azioni Nuovo branch, Nuovo worktree e Pulisci nel piè di pagina del menu dei branch, con evidenziazione della ricerca; Pulisci resta disabilitato quando non c'è nulla da rimuovere in sicurezza.
- **Lista di cose da fare della sessione** — Aggiunta una lista di cose da fare della sessione che sostituisce le attività dei Goal, mostrando l'avanzamento dell'agente in tempo reale e conservando attività e Goal alla chiusura.
- **Stili del campo di input** — Aggiunti gli stili Semplice, Standard e Dettagliato nelle Impostazioni con anteprima in tempo reale, barra reattiva e conferma opzionale delle risposte (#270, #276).
- **Impostazioni di delega** — Aggiunta una pagina dedicata Impostazioni → Delega per le istruzioni di orchestrazione, e modifica diretta nelle istruzioni dello Stile di output con ripristino dei predefiniti (#291).
- **Sotto-agenti esecutori di routine** — Aggiunta la selezione di un sotto-agente esecutore con il proprio modello per attività pianificate e webhook.
- **Importazione da Claude Desktop Cowork** — Aggiunta l'importazione delle conversazioni da Claude Desktop Cowork, con le conversazioni speciali elencate per prime (#283).
- **Link ai percorsi nella chat** — Aggiunta l'apertura dei link ai percorsi del PC dalla chat: le cartelle si aprono come radice nel pannello File e i file visualizzabili in Visualize (#277).
- **Gesti per le immagini su smartphone** — Aggiunti pinch-to-zoom, panoramica e doppio tocco per ingrandire le immagini nella chat e in Visualize su smartphone (#275).
- **Utilizzo delle chiamate Fast** — Aggiunta una riga di riepilogo dell'utilizzo per le chiamate Fast di un modello, con tabelle ottimizzate per gli schermi dei telefoni (#288).
- **Automazione del ciclo di vita delle sessioni** — Aggiunta l'archiviazione automatica delle sessioni inattive dopo 7 giorni e la loro eliminazione dopo 90 giorni durante i periodi di inattività.
- **Sospensione delle notifiche a PC attivo** — Aggiunta la sospensione delle notifiche push sullo smartphone mentre questo PC è attivamente in uso.

### Modifiche

- Le righe di attività degli strumenti ora raggruppano le operazioni ripetute in etichette con conteggio e nome dell'attività, come «Gestione worktree ×4».
- Le impostazioni e le istruzioni modificate ovunque vengono ora applicate al turno successivo senza riavviare le sessioni né invalidare la cache dei prompt.
- La ricerca web viene ora caricata immediatamente senza passaggi differiti di chiamata degli strumenti, rendendo più rapide le query.
- Il gesto di scorrimento per chiudere il browser remoto su smartphone ora funziona solo dal bordo sinistro per evitare chiusure accidentali durante l'interazione.
- L'indicatore dell'utilizzo dei token dell'agente nel campo di input si aggiorna ora entro circa un secondo da ogni chiamata al modello.
- La garbage collection nei momenti di inattività pulisce ora anche la memoria buffer esterna, riducendo l'ingombro di memoria del daemon.
- Modificato il limite di tempo di un Goal impostandolo come solo tetto massimo; gli agenti terminano non appena il lavoro è verificato invece di occupare l'intero periodo, rimuovendo `--time-mode`.

### Correzioni di bug

- Risolto il problema della perdita dei turni non salvati dopo crash o riavvii grazie al passaggio duraturo dei turni e al ripristino tramite checkpoint.
- Risolto il crash del renderer desktop al rilascio del mouse dopo aver selezionato del testo trascinando.
- Risolto il problema del cambio di sessione che ricostruiva la cronologia o rieseguiva le animazioni mantenendo montate le conversazioni recenti.
- Risolto il problema dei Goal bloccati che conteggiavano il tempo di inattività nel budget, ripetevano le notifiche o sostituivano un Goal esistente senza conferma.
- Risolta la scadenza degli accessi ai connettori dopo un'ora richiedendo token di aggiornamento ed evitato lo scambio di account con nomi riutilizzati (#285).
- Risolto l'errore di aggiornamento dei plugin su Windows con errori di blocco file `EPERM` durante la ridenominazione delle cartelle (#284).
- Risolti gli errori di installazione causati dalla rimozione degli script di onnxruntime-node durante la pulizia degli embedding (#282).
- Risolto il blocco all'avvio del servizio di memoria dovuto a blocchi PostgreSQL orfani dopo la chiusura imprevista di un processo (#278).
- Risolto il malfunzionamento di reCAPTCHA e dei widget di autenticazione nel browser integrato concedendo l'accesso all'archiviazione compatibile con Chrome.
- Risolto il problema per cui i report dei sotto-agenti non raggiungevano l'agente Lead in caso di promemoria, input in coda o errori successivi.
- Risolto il problema di Computer Use che riavviava l'host di input in caso di letture lente dello schermo e segnalava osservatori guasti durante brevi pause di input.
- Risolto il problema per cui le ricerche nella memoria perdevano le parole di contenuto in coreano nelle query miste e ottimizzata la scansione per termini esatti.
- Risolto il problema dei link web e delle schede del browser trasmesse su smartphone che non si adattavano agli schermi mobili o non si aprivano in Visualize.
- Risolta la sovrapposizione delle righe dei colori con le descrizioni nelle finestre strette di Impostazioni ed evitato che modifiche simultanee sovrascrivessero le istruzioni (#287).
- Risolto il problema per cui l'esecuzione di `npm ci` all'interno di un worktree svuotava il `node_modules` del checkout principale; ora ogni worktree installa le proprie dipendenze.
- Risolto il problema per cui il nuovo invio di un'attività non avviata (ad esempio in cartelle senza supporto ai worktree) ripeteva «could not be resumed» fino al riavvio (#279).
- Risolto il problema degli strumenti Git e documenti Office che fallivano su Windows quando il percorso della cartella temporanea della sessione diventava troppo lungo.
- Risolta l'assenza del controllo dello sforzo di ragionamento per i modelli Vertex AI Gemini 4 Argon e Gemini 3.8 Flash; la scelta (Basso, Medio, Alto) viene ora visualizzata e inviata con la richiesta (#292).

## v1.4.2 - 2026-10-29

Migliorato l'harness degli agenti con Explore, un agente dedicato all'esplorazione, e una verifica più solida grazie alla skill Test Suite, oltre al supporto per Vertex AI e per più account per connettore.

### Nuove funzionalità

- **Explore** — Aggiunto un agente di esplorazione opzionale in sola lettura a cui Lead può affidare più domande sul codice contemporaneamente; il modello si sceglie in Workflow → Agenti integrati.
- **Skill Test Suite** — Aggiunta una skill integrata per scrivere, eseguire, diagnosticare e ripulire i test di un progetto.
- **Vertex AI** — Aggiunto Vertex AI con modelli Gemini, Claude e open, con accesso tramite chiave dell'account di servizio, login gcloud o chiave API in modalità express (#249).
- **Più account in un connettore** — È ora possibile collegare più account allo stesso connettore; gli agenti usano l'ultimo account utilizzato, a meno che non ne venga indicato un altro.
- **Chiavi e header per provider personalizzati** — Aggiunte chiavi API aggiuntive che subentrano quando una esaurisce la quota, oltre a header HTTP personalizzati per ogni richiesta (#233, #239).
- **Autorizzazioni degli strumenti dei connettori per i bot** — Aggiunte le opzioni Auto, Richiede approvazione e Disabilitato per singolo strumento di ogni connettore nel profilo di un bot (#264).
- **Approvazione dal bot sullo schermo** — Aggiunti la richiesta e i pulsanti Consenti e Nega nel fumetto del bot sullo schermo.
- **Interruzione di tutti i comandi in background** — Aggiunto `/stop` per fermare tutti i comandi in background di una sessione, oltre a `/shells` e `/mcp login` nell'app desktop.

### Modifiche

- Gli agenti ora correggono la causa di una verifica fallita invece di rieseguirla, aumentarne il timeout o saltarla.
- I check-in periodici dei bot e il preriscaldamento della cache dei prompt sono ora disattivati per impostazione predefinita.
- L'app desktop e la CLI ora seguono il proxy di sistema, con script PAC ed eccezioni applicati per singolo indirizzo su desktop, mantenendo diretti gli host locali e sulla rete LAN.
- Le righe di attività degli strumenti ora mostrano il tempo trascorso solo mentre un comando è in esecuzione.
- Gli agenti fermati perché ritenuti bloccati senza progressi ora lasciano una riga `stall_abort` in `history/tool-failures.jsonl`, così da poter segnalare un'interruzione errata.
- Git su Windows ora avvia direttamente `git.exe` e registra le modifiche del turno con meno processi, rendendo più rapidi i turni, Annulla/Riapplica e le chiamate allo strumento git.

### Correzioni di bug

- Corretto l'arresto dei comandi su Windows: i processi figli rimanevano in esecuzione dopo Ferma, Rilascia comunque, un timeout o la chiusura di una sessione, un comando in background poteva bloccarsi durante l'arresto e un processo più vecchio non correlato poteva essere scambiato per un processo residuo (#259). Ogni comando ora viene eseguito nel proprio job di Windows; `MIXDOG_SHELL_ALLOW_BREAKAWAY=1` consente a un comando di avviare processi al di fuori di esso.
- Corretto il problema per cui una stanza di gruppo ripeteva «non ha potuto rispondere» per ogni bot all'esaurimento del limite di utilizzo; ora si ferma una sola volta e ne indica il motivo.
- Corrette le viste delle sessioni: nelle sessioni lunghe o compattate non era possibile scorrere fino al primo messaggio, compariva «Sessione non disponibile» mentre altre sessioni inviavano aggiornamenti di grandi dimensioni e il cassetto Sessioni del telefono apriva la pagina Bot invece della chat.
- Corretto il mancato import delle conversazioni Codex conservate solo come file compressi (#262).
- Corretto l'accesso ai connettori che ripeteva l'errore "Unrecognized client_id" dopo che il servizio aveva dimenticato la registrazione di Mixdog (#269).
- Corretto il taglio degli URL di accesso lunghi nella TUI e aggiunto `Ctrl+Y` per copiarli (#261).
- Corretto il mancato avvio dell'input vocale e il fallimento del salvataggio delle impostazioni o delle sessioni sui PC Windows sotto carico.
- Corretto lo sconfinamento delle celle con testo cinese o giapponese oltre la cornice della tabella.
- Corretto il problema per cui nei modelli Vertex AI mancava la scelta del livello di servizio (Standard, Flex, Priority) e le richieste Flex in coda venivano interrotte dopo un minuto (#271).
- Corretto il problema per cui una singola lettura fallita dell'avanzamento bloccava l'aggiornamento del timer di attività, facendo fermare per errore l'agente come se non stesse più avanzando.
- Corretto il problema per cui `verify` di Computer Use rinunciava dopo 2 secondi indipendentemente da `timeout_ms` e attendeva inutilmente quando il testo di una finestra con privilegi elevati non poteva essere letto (#274).

## v1.4.1 - 2026-10-27

Corretti l'accesso tramite SSH, gli errori di configurazione dell'accesso al PC e l'arresto degli agenti sui modelli Anthropic, e aggiunto un selettore di vista per le schede di Visualize affiancate.

### Nuove funzionalità

- **Accesso senza browser** — Aggiunto l'accesso tramite codice del dispositivo per ChatGPT e Grok, con l'URL o il codice di accesso mostrato nel riquadro TUI via SSH o in assenza di uno schermo (#242).
- **Selettore di vista di Visualize** — Aggiunto un selettore di vista all'indicatore a pillola dello zoom di una scheda di Visualize affiancata, per mostrare entrambi i riquadri o uno alla volta.
- **Installazione APK dalla chat** — Aggiunta l'apertura di un APK scaricato nel programma di installazione pacchetti di Android anziché nel foglio di condivisione (#241).

### Modifiche

- Modificati i bot per raggiungere un altro bot tramite il suo bot id durante l'invio, la lettura o la verifica.
- Modificati la barra laterale, i punti di non letto e l'avvio degli agenti per rispondere più velocemente in presenza di lunghi elenchi di sessioni.

### Correzioni di bug

- Corretto l'errore di configurazione dell'accesso al PC sui computer la cui radice dell'unità presenta un'autorizzazione di sola ereditarietà, mostrando il motivo per cui un'approvazione non è stata completata (#251).
- Corretto l'arresto per inattività degli agenti sui modelli Anthropic mentre pensavano o scrivevano un file di grandi dimensioni (#248).
- Corretti gli agenti su route personalizzate di Responses che andavano in timeout di inattività prima del loro primo output (#244).
- Corretti Computer Use, Browser Use e i callback di accesso che fallivano con l'errore "bad port" su alcuni PC.
- Corretta la selezione di un modello principale sul provider di un fallback che falliva con "duplicate route provider".
- Corretto il passaggio automatico a un modello di fallback che inviava tutti gli strumenti MCP contemporaneamente.
- Corretta la perdita della cronologia iniziale, dei titoli o delle pagine nelle conversazioni importate di Claude e Codex, e mostrato l'uso degli strumenti come righe di attività compresse (#245).
- Corretti i worktree orfani che rimanevano indietro e il branch predefinito che veniva acquisito in un worktree gestito (#247).
- Corretto un bot che risultava ancora al lavoro dopo la fine del lavoro delegato e la mancanza del punto di completamento in una sessione compattata.
- Corretta la ricostruzione della cache dei prompt dopo una richiesta interrotta o un riavvio.
- Corretta la perdita del bordo inferiore per tabelle o blocchi di codice che chiudono una risposta, e la scomparsa della spaziatura tra celle nelle tabelle strette su smartphone.

## v1.4.0 - 2026-10-27

Migliorato il lavoro remoto dal telefono insieme a Browser Use e Computer Use e ottimizzato l'harness degli agenti per saltare i controlli ridondanti e completare il lavoro più velocemente.

### Nuove funzionalità

- **Schermo PC remoto** — Aggiunta la visualizzazione e il controllo dello schermo del PC dal telefono tramite una connessione diretta WebRTC con tasti speciali e un indicatore di stato a pillola sul PC.
- **Accesso al PC** — Aggiunto l'accesso opzionale alle richieste dell'amministratore, alla schermata di blocco e a `Ctrl`+`Alt`+`Del` dal telefono, approvato una volta nella configurazione di Computer Use o con la password di Windows.
- **Visualizzazione live del browser** — Aggiunto lo streaming del browser in-app sul telefono tramite WebRTC, con adattamento delle pagine di controllo allo schermo e digitazione diretta dalla tastiera dello smartphone.
- **Controlli delle notifiche** — Aggiunte impostazioni di notifica per dispositivo, silenziamento delle conversazioni, orari di silenzio e notifiche di errore in Impostazioni → Notifiche, con Consenti sulle notifiche di approvazione (#221, thanks @dislight1123).
- **Lavoro delegato dai bot** — Aggiunta una riga in tempo reale per attività sotto la risposta per il lavoro che un bot delega, che mostra l'avanzamento e consente di rispondere alle domande nella chat.
- **Accessi salvati** — Aggiunto l'accesso automatico con credenziali salvate e codici monouso, gestito in Impostazioni → Autenticazione, senza che il modello veda mai i dati segreti.
- **Importazione accessi da Chrome** — Aggiunta l'importazione degli accessi salvati di Chrome, compresi quelli crittografati associati alle app più recenti, nella pagina Accessi rinnovata con un selettore per salvare/mantenere l'accesso.
- **Accesso dalla tua email** — Aggiunta l'apertura dei link di accesso e la compilazione dei codici dalla tua email verificata, memorizzando il provider di identità utilizzato da ciascun sito.
- **Accessi salvati in Chrome ed Edge** — Aggiunta la compilazione degli accessi salvati nel tuo Chrome o Edge tramite Computer Use senza esporli al modello.
- **Preriscaldamento della cache dei prompt** — Aggiunto il preriscaldamento automatico della cache dei prompt per i modelli Anthropic in Impostazioni → Contesto, che apprende le abitudini di ritorno e prepara i bot prima delle esecuzioni pianificate.
- **Più connessioni Google** — Aggiunta la connessione di più account Google a Gmail, Calendar e Drive, scegliendo l'account per ciascuna richiesta con un chiaro avviso di accesso.

### Modifiche

- Modificati gli agenti per verificare una sola volta al termine di tutte le modifiche anziché a metà attività, eseguire insieme le chiamate agli strumenti indipendenti e mantenere brevi gli aggiornamenti di avanzamento.
- Modificate le Impostazioni dividendole in quattro sezioni: Base, Comportamento dell'IA, Integrazioni e Supporto.
- Modificato il menu Sessioni per consentire di scegliere quali sezioni della barra laterale visualizzare.
- Modificati digitazione, cambio di sessione e scheda, Cerca, Impostazioni, pannelli laterali, terminale e Modifiche per aprirsi istantaneamente, con animazioni di stato più fluide.
- Modificate le approvazioni provenienti da sessioni delegate dai bot per comparire in ogni chat in attesa, con lo stesso testo e gli stessi tasti su ogni scheda di approvazione.
- Modificate le righe di sessioni e bot per mostrare un triangolo ambra per l'attesa di approvazione, un'icona a punto interrogativo per una domanda e il conteggio dei lavori in attesa.
- Modificate le sessioni di attività dei bot e i sotto-agenti per avere un proprio punto di non letto, contrassegnato come letto insieme alla chat a cui fanno riferimento.
- Modificato il telefono associato per leggere, visualizzare in anteprima, scaricare e aprire i file esattamente come fa il PC.
- Modificato il selettore di file `@` per elencare prima i percorsi poco profondi, aprirsi con i lavori recenti e trovare file nelle cartelle collegate (#228, thanks @reeves-ai-lch).
- Modificato Visualize per aprire pagine da qualsiasi cartella locale, denominando le pagine indice con il nome della loro cartella.
- Modificati il popup di utilizzo e la barra di utilizzo fissata per mostrare ciascun limite come una riga sopra una barra a larghezza intera.
- Modificato lo strumento shell per accettare una cartella di lavoro facoltativa e rifiutare comandi di sospensione sleep di 2 secondi o più.
- Modificate le esecuzioni del terminale dell'agente e le pagine del browser per mostrare la relativa scheda sul PC e sui dispositivi associati, aprendosi direttamente dalle righe della trascrizione.
- Modificato Browser Use per limitare le pagine in background per sessione e chiuderle al termine di un turno.
- Modificate le attese dei tentativi per mostrare un motivo prestabilito e un conto alla rovescia in tempo reale al posto del testo dell'errore non elaborato.
- Modificate le chat dei bot per non mostrare alcuna scheda dei file modificati sotto una risposta, separare i messaggi distanti e condividere una sola riga per passaggio di consegne e orario.
- Modificato l'elenco delle lingue per mostrare il coreano con il proprio nome nativo.
- Modificato il controllo periodico di Mixy per essere eseguito ogni ora per impostazione predefinita, con l'intervallo selezionabile in Impostazioni → Bot.
- Modificata l'app per smartphone per connettersi direttamente al tuo PC quando la rete lo consente, passando automaticamente al relay.
- Modificati i pannelli laterali per condividere un'unica larghezza, regolabile da 280 a 1160 pixel.
- Regolata la chiusura del dock laterale del telefono scorrendo in qualsiasi punto del riquadro, con un'animazione più fluida per le righe del cassetto e gli effetti shimmer del testo.

### Correzioni di bug

- Corretta la perdita del layout a riquadri divisi quando viene reimpostata la memoria locale dell'app.
- Corretto lo spostamento di bordi dei pannelli, divisori e colori all'apertura o alla chiusura di un pannello laterale.
- Corretta la scomparsa del contenuto del cassetto del telefono durante lo scorrimento di chiusura.
- Corretto il bot fissato che lasciava l'estremità destra del campo di input dopo la chiusura di un pannello laterale e le chat che scendevano di una riga all'apertura.
- Corretta la riga di un bot che non ruotava né mostrava punti di non letto mentre le sue sessioni di attività lavorano.
- Corretto il clic su una notifica desktop che lasciava la barra laterale sulla sessione precedente o non produceva alcun effetto con la finestra nascosta.
- Corretta la risposta a una scheda di domanda al termine di una chat che impediva alla trascrizione di seguire la risposta.
- Corrette le sessioni di attività create con un modello esplicito che fallivano con "service is not defined".
- Corretto il controllo periodico di Mixy che veniva eseguito mentre l'app desktop era ancora in uso.
- Corretto Computer Use che digitava in finestre che si portavano autonomamente in primo piano e scriveva in campi di sola lettura o disattivati.
- Corrette le password salvate più lunghe di 4.096 caratteri che venivano troncate e i dati segreti più corti di quattro caratteri che non venivano mascherati nelle chat.
- Corretta la perdita del tentativo in coda di un turno fallito e della scelta delle abilità di una routine dopo un riavvio (#229, thanks @22nsuk).
- Corretto il ripristino automatico della quota tramite SSH che leggeva la quota del server anziché quella del PC quando quest'ultimo manteneva l'accesso (#232, thanks @22nsuk).
- Corretto `Option`+`Left`/`Right` che non spostava il cursore per parola nei campi di testo su macOS (#230, thanks @wudys).
- Corretta la selezione del contesto del profilo di un agente che non veniva conservata (#226, thanks @22nsuk) e Cursor che falliva su conflitti di contesto memorizzati (#225, thanks @22nsuk).
- Corretta una sessione di attività in attesa visualizzata come bloccata e un account connettore disattivato che non poteva essere riattivato.
- Corretta la perdita della ripetizione in caso di errore di sessione scaduta e il pannello del browser che mostrava una pagina vuota dopo la chiusura dell'ultima pagina.
- Corretto l'errore "This conversation has no such attachment." al clic su un allegato in conversazioni lunghe o compattate.
- Corretto il pannello degli agenti sul telefono che mostrava un titolo Profilo duplicato sopra le proprie schede.
- Corretta la vista Modifiche del pannello laterale intitolata Profilo dopo che il profilo di un bot era stato aperto per l'ultima volta lì.
- Corretto il blocco e il successivo salto dell'elenco delle sessioni e della chat su telefoni Android dopo uno scorrimento veloce.
- Corrette le intestazioni di sezione della barra laterale che rimanevano evidenziate dopo un clic e il relativo indicatore di caricamento che scompariva mentre veniva mostrato il pulsante del menu.
- Corretta la compattazione di una conversazione che perdeva le abilità e le regole correnti anziché ricostruirle dalle fonti attive.
- Corretta Mixy che appariva da sola dopo un controllo di avvio non riuscito, leggeva i controlli periodici e poi scompariva (#243, thanks @Jichiro-S).
- Corrette le sessioni esistenti che ignoravano le impostazioni di compattazione correnti e i fork che si compattavano troppo presto (#237, thanks @22nsuk; #238, thanks @skywhale345).
- Corretti i bot che chiedevano nella chat di risolvere un CAPTCHA o un passaggio di accesso anziché cedere la pagina.

## v1.3.5 - 2026-10-24

Aggiunte le reazioni con emoji, i controlli periodici e gli accessi ai modelli su server SSH, con connettori Google verificati, scorrimenti per i pannelli su smartphone e ampie correzioni.

### Nuove funzionalità

- **Reazioni con emoji** — Aggiunte le reazioni con emoji dei bot ai messaggi dell'utente con un interruttore in Impostazioni → Generale → "Reazioni".
- **Controlli periodici** — Aggiunte revisioni in background ogni 30 minuti in Impostazioni → Profilo, in cui il bot principale controlla le sessioni attive e si attiva solo quando qualcosa richiede attenzione.
- **Accessi al server SSH** — Aggiunta l'esecuzione di modelli usando gli accessi ai provider propri di un server SSH e l'impostazione di un file di chiave privata durante la connessione (#204).
- **Connettori Google** — Aggiunti connettori integrati per Google Calendar e Drive con accesso verificato, che richiedono tutti i permessi e mantengono Gmail sulle password per le app.
- **Navigazione con scorrimento su smartphone** — Aggiunto lo scorrimento orizzontale in qualsiasi punto dello smartphone per aprire l'elenco delle sessioni o il dock dei file.

### Modifiche

- Modificate le anteprime di Office per eseguire il rendering tramite Microsoft Office in assenza di LibreOffice, rilevare immediatamente le installazioni e richiedere la password dei file protetti.
- Modificati pianificazioni, bot, stanze e sessioni Lead per poter essere rinominati dai rispettivi menu, mantenendo intatti gli orari delle esecuzioni singole.
- Modificata l'archiviazione dei segreti su Linux per ricorrere a file locali protetti quando non è disponibile un portachiavi, spiegando il motivo per cui non è possibile leggere le chiavi (#204).
- Modificate le chat dei bot per mostrare gli scambi con altre sessioni inline, consentendo di chiudere il fumetto del bot principale facendovi clic.
- Modificata l'app per aprirsi più rapidamente mostrando la chat e l'elenco delle sessioni prima del caricamento degli agenti, e il ritorno a una sessione recente ora la mostra all'istante.

### Correzioni di bug

- Corretto il problema dei bot delle stanze disattivati che continuavano a prendere turni, nominandoli chiaramente quando interpellati (#215).
- Corretto il problema delle schede di approvazione che sottraevano lo stato attivo durante la digitazione nel campo di input, e mostrato un indicatore di approvazione del browser in attesa nell'elenco delle sessioni su smartphone.
- Corretto il mancato caricamento dei lunghi output degli strumenti su smartphone tramite mostra l'output completo, e i grafici o le chat aperte bloccate sulle schermate di caricamento.
- Corretto il cambio di sessione che inviava una bozza in corso nel campo di input alla chat sbagliata (#217).
- Corretta la chiusura imprevista dei menu di riga e contestuali ogni volta che un agente in background si aggiornava o la trascrizione scorreva.
- Corretto l'accesso automatico del browser non riuscito in caso di verifica CAPTCHA o crash dei worker, mantenendo un'identità del browser coerente tra i controlli di Cloudflare.
- Corrette le coppie surrogate di emoji danneggiate che causavano il fallimento delle richieste del modello, isolando le finestre di quota completa in modo da bloccare solo i modelli interessati (#209).
- Corretti gli agenti completati contrassegnati come annullati alla chiusura, consentendo di modificare le definizioni direttamente sul posto (#211, #216).

## v1.3.4 - 2026-10-23

Corretti lo scorrimento su smartphone che si interrompeva o saltava, gli elenchi dei modelli privi dei modelli dei provider e il tremolio delle tabelle durante lo streaming delle risposte.

### Correzioni di bug

- Corretto lo scorrimento rapido su Android che si interrompeva a metà nell’elenco delle sessioni, anche subito dopo il ritorno all’app.
- Corretto lo scorrimento verso l’alto in una chat su Android che andava a scatti o saltava a metà.
- Corretto il tremolio laterale delle tabelle durante lo streaming di una risposta in una chat di programmazione.
- Corretto lo Stop di una stanza che perdeva la risposta, l’approvazione o il messaggio di un membro terminati subito dopo (#201).
- Corrette le opzioni selezionate su una scheda delle domande che andavano perse rispondendo dal campo di input (#202).
- Corretto il mancato avvio di un sotto-agente quando il relativo modello veniva indicato tramite il nome visualizzato (#203).
- Corretti gli agenti che chiedevano di chiudere i propri sotto-agenti completati anziché chiuderli autonomamente.
- Corretto l’elenco dei modelli nell’editor agenti, nel profilo del bot e nel campo di input che ometteva i modelli da OpenCode Go, OpenRouter e altri provider (#205).

## v1.3.3 - 2026-10-22

Aggiunta l’impostazione del formato orario 12/24 ore, gli allegati Office nei formati precedenti e il raggruppamento per i testi incollati lunghi, con uno scorrimento più fluido su smartphone, una compattazione più stabile e ampie correzioni per stanze e bot.

### Nuove funzionalità

- **Formato ora** — Aggiunto Impostazioni → Generale → "Formato ora" (telefono: Impostazioni → Schermo) per mostrare l’orario come Sistema, 12 ore o 24 ore.
- **Allegati Office precedenti** — Aggiunto l’invio di file `.xls`, `.doc` e `.ppt`; vengono convertiti tramite LibreOffice quando la funzionalità Office è installata (#163).
- **Testi lunghi incollati** — Aggiunto il raggruppamento dei testi incollati oltre 1.000 caratteri nel campo di input e dei messaggi inviati con più di 20 righe dietro "Mostra di più" (#186).
- **Tutti in una stanza** — Aggiunto `@all` per rivolgersi a tutti i membri della stanza e la possibilità di menzionare un membro della stanza da un’altra sessione per raggiungerlo (#164, #180).
- **Nuova attività senza progetto** — Aggiunto `Ctrl+Alt+N` per aprire una nuova attività non associata a un progetto (#185).
- **Tutti gli account di utilizzo** — Aggiunta l’espansione di tutti gli account connessi nel pannello di utilizzo e nella barra laterale delle attività.
- **Input immagini per modello** — Aggiunta la scelta Auto/Attivo/Disattivo per "Input immagini" su ciascun modello di provider personalizzato (#191).
- **Barra degli obiettivi** — Aggiunti un anello di avanzamento, una barra compatta con solo conteggio e una conferma di interruzione in linea alla barra degli obiettivi.

### Modifiche

- Modificato l’elenco delle sessioni per nascondere sotto-agenti e sessioni archiviate; le sessioni dei sotto-agenti inattive vengono archiviate dopo 3 giorni ed eliminate dopo 30 (#165).
- Modificato il cambio di modello di un bot per essere applicato alle chat aperte a partire dal turno successivo (#166).
- Modificate le approvazioni dei bot in modo da chiedere conferma solo nelle chat proprie del bot, mentre i membri della stanza seguono le regole della propria chat principale (#167).
- Modificato l’aspetto di Mixy con entrambe le orecchie abbassate e una coda folta dalla punta più chiara.
- Spostata la posizione del bot principale su un unico menu a discesa in Impostazioni, aggiunto un posizionamento libero e mostrata la sua immagine caricata (#178, #179).
- Modificate le sessioni degli agenti nella barra laterale per mostrare solo il nome del modello, e la sessione di attività di un bot per essere visualizzata come una singola scheda di risultato.
- Modificate le risposte di programmazione per apparire parola per parola, con i gruppi di strumenti completati indicati al passato e la riga di stato in fondo.
- Modificati i provider personalizzati per mostrare il loro nome registrato nei selettori dei modelli, nei consumi, nei workflow e negli avvisi.
- Modificati i connettori con più account, come tre account Gmail, per essere mostrati su una sola riga e con una sola icona.
- Modificato il tocco su una notifica per aprire la sessione al suo messaggio più recente.
- Modificate le schede del browser su smartphone per connettersi direttamente anziché mostrare la guida di aggiunta alla schermata iniziale.
- Modificata l’icona di notifica di Android con il marchio Mixdog.

### Correzioni di bug

- Corretto lo scorrimento verso l’alto su smartphone che si interrompeva a metà o saltava durante il caricamento dei messaggi più vecchi.
- Corretto il mancato inoltro di tocchi e trascinamenti al pannello del browser quando si utilizza Mixdog da remoto da un iPhone o iPad.
- Corretta la perdita di report degli agenti, risultati degli strumenti e strumenti MCP ritardati dopo la compattazione di una conversazione.
- Corretta l’interruzione del tracciamento di una risposta lunga o lo sblocco del tracciamento toccando il testo.
- Corretto il pallino di non letto che rimaneva su una chat che si stava leggendo in un pannello laterale.
- Corretta la modifica di un messaggio precedente che rimuoveva i relativi allegati e i riavvolgimenti che ignoravano la cronologia successiva (#186).
- Corretto il mancato rilevamento nelle conversazioni aperte degli agenti attivati o disattivati (#184).
- Corretto il blocco delle risposte al limite di output e la mancata risoluzione di una valutazione dello sforzo di ragionamento non funzionante (#183).
- Corretto un bot rimosso che continuava il suo lavoro nelle stanze e nelle conversazioni (#180).
- Corretto l’aggiramento del limite tra bot da parte dei bot che transitavano attraverso attività in background.
- Corretto un backup delle impostazioni non riuscito che eliminava prematuramente i backup corretti (thanks @22nsuk).
- Corretta la perdita di elementi dello schermo in Windows Computer Use durante un’acquisizione (#173, thanks @22nsuk).
- Corretto il rifiuto da parte dell’ordinamento della memoria delle risposte del classificatore che elencavano intervalli di righe (#170, thanks @134634623).
- Corretto lo staging delle modifiche Git nei file che non sono in formato UTF-8 (#177).
- Corretta la mancata visualizzazione della mascotte quando la relativa immagine era priva di dimensioni.

## v1.3.2 - 2026-10-21

Aggiunti temi e skin con foto, l’overlay del bot principale e il cambio di workflow e modalità di delega a metà conversazione, con firma del codice per Windows e ampie correzioni per compattazione, approvazioni e allegati.

### Nuove funzionalità

- **Temi** — Aggiunta Impostazioni → Tema per scegliere Sistema, Buio o Bianco, una delle quattro skin con foto animate, una propria foto o un breve video, oltre al carattere e alla dimensione del testo in una sola schermata.
- **Overlay del bot principale** — Aggiunto il bot principale posizionato sopra il campo di input dell’app per PC, che mostra le risposte in un fumetto che sfoglia autonomamente le risposte lunghe; fai clic per inviare un messaggio, oppure fai clic con il tasto destro per dimensioni, fissaggio della posizione e impostazioni. Sceglilo in Impostazioni → Bot.
- **Modelli di fallback** — Aggiunti modelli di fallback a Lead, al bot principale e ai profili dei bot, passando al modello successivo quando uno raggiunge il limite di utilizzo.
- **Cambio di workflow e delega** — Aggiunto il passaggio di workflow e modalità di delega dal menu dei modelli durante una conversazione; si applica dal turno successivo solo a quella conversazione.
- **Compattazione intelligente** — Aggiunto Impostazioni → Contesto → "Modello di riepilogo della compattazione" con Intelligente, Maintainer o Modello della conversazione. Intelligente è l’opzione predefinita.
- **Base di ragionamento automatico** — Aggiunto Impostazioni → Generale → "Base di ragionamento automatico" per scegliere il livello di riferimento su cui opera Auto.
- **Generazione di immagini** — Aggiunta la generazione di immagini in Studio con i modelli grafici di OpenRouter e NanoGPT.
- **Posizione del pannello laterale** — Aggiunta l’opzione in Impostazioni → Generale per posizionare il pannello laterale a destra, in basso o automaticamente.
- **Layout della pagina dei bot** — Aggiunta la possibilità di trascinare i bot per riordinarli, mostrare o nascondere il bot principale, i bot, le stanze e gli agenti dal menu `…`, oltre a un unico posto per le attività in corso.

### Modifiche

- L’installer e l’applicazione Windows ora dispongono di firma del codice, riducendo gli avvisi di sicurezza di Windows e i falsi positivi degli antivirus.
- Le approvazioni di browser-use sono passate dalle finestre del sistema operativo a schede di approvazione nella chat, e anche i caricamenti di file richiedono ora conferma.
- Le schede di approvazione mostrano ora il bot richiedente e una domanda su una riga, si rifiutano con un clic e non si rifiutano mai da sole durante l’attesa.
- Le richieste di approvazione dei sotto-agenti compaiono ora anche nella chat principale, con "Apri sessione" per passare direttamente lì.
- I profili dei bot elencano ora gli elementi impostati su "Consenti sempre" e permettono di ripristinare ciascuno su "Chiedi di nuovo".
- Pianificazioni e webhook chiedono ora conferma una sola volta al salvataggio e non più durante l’esecuzione; pagamenti ed eliminazione permanente non vengono mai eseguiti senza presidio.
- Un telefono collegato può ora solo restringere, mai ampliare, le autorizzazioni e i connettori dei bot.
- Un bot disattivato rimane nella pagina dei bot come "Disattivo" per poter essere riattivato ed è possibile nasconderlo separatamente dalla barra laterale (#153).
- I sotto-agenti si espandono ora facendo clic sul volto o con clic destro su "Mostra sotto-agenti" anziché tramite una freccia.
- Nel selettore dei modelli è stato rimosso l’interruttore "Ragionamento automatico" e posto Auto in cima all’elenco dello sforzo.
- Il selettore dei modelli si apre ora subito sotto la sua riga, e i provider personalizzati mostrano il nome assegnato.
- Regolate le stanze dei bot in modo che conversino naturalmente anziché concordare tra loro ogni volta; in assenza di un modello Maintainer, ogni bot menzionato risponde una sola volta.
- I messaggi tra bot mostrano ora il bot mittente e quello destinatario, limitando lo scambio continuo tra bot a tre passaggi.
- Le notifiche di risposta dei bot su PC e telefono utilizzano ora il nome del bot o della stanza come titolo.
- Il pulsante Git del campo di input apre ora la scheda Git, dove "Crea PR", "commit · push" e "Crea commit" hanno ciascuno il proprio pulsante "Esegui".
- La scheda di fine attività mostra ora solo le miniature dei file collegati nella risposta o aperti nel pannello laterale.
- Modificato lo scorrimento in modo che la vista si muova solo quando si scorre e torni a seguire le nuove risposte una volta raggiunto il fondo; le risposte lunghe che arrivano tutte insieme iniziano dalla loro prima riga.
- Un server MCP lento ritarda la prima risposta al massimo di 3 secondi; gli strumenti che si collegano successivamente sono disponibili dal turno seguente.
- Modificate le risposte in streaming per apparire a piccoli passi con una breve dissolvenza sulle nuove parole, in modo che il testo non compaia più a blocchi.
- Aggiunto il fissaggio degli agenti nella pagina dei bot dal menu del clic destro, e "Mantieni agenti terminati" nel menu `…` per 1 ora, 1 giorno, 7 giorni o Per sempre.
- Aggiunto "Illimitato" alla pulizia automatica delle sessioni inattive.
- Regolata la riga di token e costo nella finestra dell’agente per mantenere la propria posizione fin dall’inizio, evitando salti visivi.
- Regolate le indicazioni dello strumento setup in modo che l’IA possa impostare la riga di attivazione (`when_to_use`) quando crea o modifica una skill.

### Correzioni di bug

- Corrette le chat di Anthropic con immagini grandi o PDF che fallivano ripetutamente con "attachmentReference: Extra inputs are not permitted".
- Corretto l’allegato di più PDF che bloccava la chat per superamento del contesto; gli allegati grandi restano su questo PC e vengono lette solo le parti necessarie (#150).
- Corretto il testo RTF copiato da Word, Excel o da un browser che veniva allegato come immagine (#135).
- Corretti gli allegati non inviati che scomparivano dopo aver visitato un’altra sessione (#139).
- Corretto il modello e lo sforzo di ragionamento di Lead che cambiavano a ogni apertura di una nuova attività (#149).
- Corretto Claude Opus 5.5 che rispondeva in inglese anziché in coreano al termine di attività lunghe; le risposte finali di Lead e dei bot vengono ora fornite in coreano.
- Corretti i file di impostazioni e account che si corrompevano dopo un arresto forzato con perdita di accessi e preferenze; vengono ora ripristinati dall’ultima copia valida (#151).
- Corretta la creazione o modifica di file in cartelle sincronizzate come NAVER MYBOX che falliva con EPERM (#138).
- Corretto l’elenco dei modelli che rimaneva vuoto dopo l’accesso a OpenCode Go (#141).
- Corretta l’installazione interrotta del motore code-tidy che rimaneva bloccata senza reinstallarsi; ora segnala l’errore e reinstalla per singolo motore (#152).
- Corretto il salvataggio di un provider personalizzato con un elenco modelli lento che falliva per timeout.
- Corretto l’avvio di una nuova attività che riportava a una schermata vuota.
- Corretto l’elenco dei sotto-agenti completati che scompariva dopo il riavvio dell’app o del servizio in background.
- Corretti i sotto-agenti nelle attività delegate dal bot principale che riportavano una risposta interlocutoria come risultato prima di finire.
- Corrette le attività in attesa di approvazione visualizzate come bloccate o interrotte da un timeout.
- Corretti i sotto-agenti che seguivano le impostazioni di contesto, sforzo di ragionamento e velocità della chat principale ignorando l’impostazione di Maintainer.
- Corretta una risposta lunga arrivata tutta insieme che appariva vuota e sbiadita per un istante.
- Corretto un input in coda arrestato che veniva rieseguito dopo il ripristino (#142, thanks @22nsuk).
- Corretti i processi shell la cui uscita non era mai stata confermata che venivano trattati come terminati (#133, thanks @22nsuk).
- Corrette le attività in esecuzione che perdevano la loro protezione quando il record dell'area di lavoro era danneggiato (#117, thanks @22nsuk).
- Corretti i modelli Cursor che perdevano gli ID di chiamata dello strumento e i passaggi di strumenti bloccati che non terminavano mai (#156, thanks @22nsuk).
- Corretto l’indicatore di digitazione che non scompariva mai nelle stanze dei bot e i messaggi inviati a metà risposta che andavano persi.
- Corretto l’avviso "results omitted" che non appariva nella chat di un bot quando si accumulavano molti risultati di routine.
- Corretto il conteggio dei non letti nell’elenco dei bot che conteggiava anche le chiamate degli strumenti.
- Corrette le notifiche di completamento per altre sessioni che non apparivano mentre l’app era visibile.
- Corretto l’elenco delle sessioni che saltava sui telefoni al variare dell’ordine durante lo scorrimento e le schede delle impostazioni su iPhone che non si chiudevano toccando all’esterno.
- Corretti i collegamenti email nelle risposte che non producevano alcuna azione al clic.
- Corretti gli hook PreToolUse che venivano saltati nelle sessioni riaperte in seguito, come nel turno di completamento di un agente (#161).
- Corretto l'accesso a GitHub che rimaneva bloccato su "Avvio dell'accesso a GitHub…" (#162).
- Corretto il livello di ragionamento che continuava a mostrare Auto dopo averne selezionato un altro (#131).
- Corretto il pulsante a schermo intero dei video nel pannello laterale che non produceva alcuna azione (#160, thanks @Deno2026).
- Corretta l’app che mostrava "Object has been destroyed" alla chiusura della finestra con l’overlay del bot principale attivo.
- Corretto un comando Git lento che causava la riconnessione dell'app al servizio in background e la perdita temporanea degli aggiornamenti della sessione in tempo reale.

## v1.3.1 - 2026-10-20

Una patch di stabilizzazione per i problemi riscontrati dalla 1.3.0, con un valutatore dello sforzo di ragionamento aggiornato.

Ci scusiamo per il fatto che l'aggiornamento a 1.3.0 abbia ripristinato alcuni dati del flusso di lavoro per alcuni utenti.

### Modifiche

- Modificati i messaggi inviati durante un'attività in corso per comparire immediatamente nella chat, con **Invia ora** finché non vengono letti; la coda sopra il campo di input è stata rimossa.
- Modificate le schede di approvazione per azioni in uscita per apparire solo quando un bot invia, pubblica o elimina; le sessioni di programmazione non richiedono più conferma.
- Modificati il bot rappresentativo e Lead per mantenere modelli separati, e l'invio senza modello apre il selettore dei modelli invece di sceglierne uno automaticamente.
- Modificati i bot e gli agenti per trasferire allegati e file generati quando si passano il lavoro tra loro.
- Modificate le schede visualize a una sola scheda per attività, raccogliendo le pagine aperte come miniature.
- Modificate le finestre di dialogo di conferma come l'eliminazione da quella predefinita di Windows a finestre corrispondenti al tema dell'app.
- Rimossi il selettore dei modelli e l'indicatore di contesto dal campo di input delle stanze di bot.
- Modificato GitHub in modo che non sia più un connettore; utilizza direttamente la GitHub CLI con account connesso.
- Regolati gli avvisi di errore per mostrare un messaggio chiaro anziché l'errore grezzo quando un modello non è disponibile o una chiave non è valida.
- Regolati gli stili di output in modo che le risposte scelgano paragrafi, tabelle o elenchi a seconda del contenuto.
- Modificato il valore tok/s del campo di input per conteggiare l'attesa del primo token, allineandosi alla finestra Utilizzo.
- Modificato lo sforzo di ragionamento automatico per usare il valutatore del ragionamento automatico v7, che concorda con le valutazioni di riferimento più spesso rispetto a v6.

### Correzioni di bug

- Corretto il salvataggio delle opzioni di modello di Lead che non riusciva con "model selection contains an unsupported field" (#132).
- Corrette le chat con bot che fallivano con "provider message prefix changed outside compaction".
- Corretto il modello di Lead vuoto dopo l'aggiornamento a 1.3.0; ora adotta il modello usato l'ultima volta in una nuova attività, e i bot mantengono il modello con cui hanno chattato.
- Corretti i vecchi agenti personalizzati che apparivano come bot dopo l'aggiornamento a 1.3.0.
- Corretta la personalità del bot rappresentativo che confluiva nelle sessioni di programmazione.
- Corretto il bot rappresentativo che non inviava il resoconto dopo aver passato il lavoro a un'altra sessione; i resoconti ora proseguono anche dopo il riavvio.
- Corrette le sessioni di attività degli agenti create dal bot rappresentativo che si aprivano con un modello vuoto ("Seleziona modello").
- Corretto il passaggio alla pagina Bot che sostituiva l'area principale con la chat del bot rappresentativo.
- Corretto il campo di input che non accettava testo dopo l'eliminazione di una stanza di bot.
- Corretti gli agenti che non passavano al modello successivo quando il primo raggiungeva il limite di utilizzo.
- Corretto il caricamento infinito sul telefono quando il PC collegato era spento; ora segnala l'impossibilità di connettersi e consente di riprovare (#134).
- Corretto lo scorrimento sul telefono che si arrestava o saltava durante il caricamento dei messaggi precedenti.
- Corretto il pannello visualize che si apriva lentamente sul telefono.
- Corretto Gemini 4 Argon che falliva con un errore 404 durante l'accesso con Antigravity.

## v1.3.0 - 2026-10-20

Aggiunti un sistema di bot e il supporto a più connettori, tra cui Gmail con password per le app, e migliorata la stabilità del client.

### Nuove funzionalità

- **Chat con bot** — Aggiunte chat con bot in stile messaggistica con thread dedicati persistenti, profili dei bot personalizzabili e il bot rappresentativo predefinito Mixy.
- **Stanze di gruppo** — Aggiunte stanze di gruppo in cui più bot collaborano, con menzioni `@`, allegati instradati ai bot interpellati e orchestrazione leggera tramite supervisore basata sul modello Maintainer.
- **Schede di approvazione per azioni in uscita** — Aggiunte schede di approvazione per l'invio di messaggi, email, post, pagamenti ed eliminazioni, che mostrano i dettagli esatti prima di qualsiasi esecuzione.
- **Routine nelle chat dei bot** — Aggiunta l'esecuzione di pianificazioni e webhook come turni diretti all'interno della chat del rispettivo bot.
- **Guida alla configurazione** — Aggiunta una guida alla prima configurazione con raccomandazioni dei modelli ruolo per ruolo e rilevamento del piano di abbonamento.
- **Connettori** — Aggiunti connettori per servizi esterni, tra cui Gmail con password per le app, così i bot possono lavorare con i tuoi account.

### Modifiche

- Modificato il campo di input su PC in una barra a riga singola che si espande con prompt più lunghi.
- Modificati i lunghi elenchi di sessioni e le trascrizioni estese per uno scorrimento più fluido.
- Modificate le viste diff di sessione per comprimere le righe non modificate e rimuovere i banner per i file mancanti.
- Modificati gli aggiornamenti dell'app per smartphone per essere scaricati in background, con lo stato visibile in Impostazioni e nella barra delle attività.
- Regolato il pannello laterale visualize per estendersi nello stesso intervallo del pannello del browser.
- Modificate le routine eliminando i campi dedicati per modello e flusso di lavoro per utilizzare le impostazioni del bot proprietario.

### Correzioni di bug

- Corretto lo scorrimento della trascrizione su smartphone che si bloccava quando una parola in streaming completava la dissolvenza durante un trascinamento.
- Corretti i messaggi in coda e i relativi allegati persi o saltati dopo un riavvio (#119, thanks @22nsuk).
- Corrette le impostazioni ripristinate da un backup più vecchio quando due salvataggi avvenivano nello stesso istante (#120, thanks @22nsuk).
- Corretti i comandi shell conclusi mentre processi figli erano ancora attivi dopo un avvio fallito o un annullamento (#124, thanks @22nsuk).
- Corretta la ricerca che elencava due volte lo stesso file con grafie di percorso diverse (#118, thanks @22nsuk).
- Corretto il salto dell’elenco sessioni quando si aggiunge o rimuove una sessione dai preferiti o la si elimina (#129, thanks @oh1701).

### Altro

- Aggiornate le traduzioni dell'interfaccia in tutte le lingue supportate.

## v1.2.6 - 2026-10-18

Il desktop ora consuma meno risorse in inattività e passa da una sessione all'altra più rapidamente, i comandi della shell passano in background dopo 60 secondi e la gestione dei modelli e l'accesso a OpenCode Go sono ora disponibili.

### Nuove funzionalità

- **Gestione dei modelli** — Aggiunta una pagina in Impostazioni per aggiungere ai preferiti e nascondere i modelli, oltre a un menu contestuale nel selettore dei modelli.
- **Accesso a OpenCode Go** — Aggiunto l'accesso a OpenCode Go con il proprio account OpenCode; sostituisce la vecchia chiave API.

### Modifiche

- Modificato il desktop per utilizzare meno CPU in inattività e passare da una sessione all'altra più rapidamente.
- Modificata la shell per spostare i comandi in background dopo 60 secondi; le notifiche di completamento ora includono il codice di uscita e l'output.
- Modificati gli elenchi dei provider per mostrare il motivo del mancato caricamento dei modelli invece di un elenco vuoto, ed è stato aggiunto un collegamento alla chiave API per i provider connessi.
- Modificata l'archiviazione o l'eliminazione di una sessione occupata richiedendo prima una conferma (#109).
- Modificate le risposte per risultare più brevi da leggere e raggruppare risultati, cause e decisioni; le tabelle ora vanno a capo invece di scorrere orizzontalmente.

### Correzioni di bug

- Corretto il blocco del backend sotto carico elevato di agent e il suo riavvio automatico, che interrompeva gli agent in esecuzione.
- Corretto l'annullamento che lasciava processi figlio e server ancora in esecuzione (#115).
- Corretto il testo incollato difficile da leggere o modificare quando era lungo (#110), e la digitazione di un singolo `/` nel campo di input (thanks @oh1701).
- Corretta la finestra di dialogo di conferma della shell che spingeva i propri pulsanti fuori dallo schermo (#114) e le cartelle `.git` vuote che bloccavano le attività (#108).
- Corretto il totale di utilizzo degli agent che escludeva gli agent chiusi (#99, thanks @22nsuk).
- Corretti gli allegati persi durante il caricamento e un agent non riuscito che contrassegnava l'intera scheda della sessione come non riuscita.
- Corretto il fallimento di ogni turno con "Workspace activity cannot be verified" dopo che un arresto anomalo ha danneggiato il registro dell'area di lavoro.
- Corretti i tempi di attesa degli account scaduti che non venivano ritentati (#106), i backup delle impostazioni che perdevano gli originali (#105) e la cronologia di utilizzo illeggibile che bloccava i totali (#103), thanks @22nsuk.

## v1.2.5 - 2026-10-18

I telefoni ora si connettono più velocemente e senza popup, il desktop non rallenta più quando sono stati eseguiti molti agent e le risposte in streaming appaiono in modo più fluido.

### Modifiche

- Modificate le connessioni dei telefoni per riconnettersi automaticamente senza popup o conti alla rovescia; un piccolo punto appare solo durante un'interruzione prolungata.
- Modificate le risposte in streaming in modo che appaiano parola per parola con una dissolvenza morbida, senza salti dovuti a Markdown incompleto; i blocchi di codice appaiono con il rispettivo contenuto.
- Modificato lo stato dell'agent per mostrare Done finché non si apre il risultato, poi Idle.
- Modificato il menu del branch per aprirsi da un pulsante `…` o con il clic destro; sui telefoni, premere a lungo su un branch.
- Modificate le pagine visualize sui telefoni per aprirsi direttamente senza la richiesta Run, come sul desktop.
- Regolati il pannello di utilizzo e il riepilogo dell'isola del campo di input per mantenere la loro altezza durante il caricamento delle cifre.
- Modificato il codice QR di installazione per Android per scaricare direttamente l'app.

### Correzioni di bug

- Corretto il problema per cui i messaggi inviati e le risposte non apparivano nella conversazione dopo il riavvio dell'app finché non veniva riaperta (#113, thanks @oh1701).
- Corretto il blocco del desktop di circa un secondo alla volta in presenza di più di 256 sessioni di agent.
- Corrette le richieste dei telefoni in attesa dietro a letture lente dell'utilizzo e di Git sul desktop.
- Corretta la disconnessione dei telefoni quando il desktop era occupato e la prima connessione dopo l'apertura dell'app che richiedeva più di 10 secondi.
- Corretti i telefoni che rimanevano bloccati su "Allowed. Connecting…" all'infinito o mostravano "Request expired" dopo l'approvazione del PC.
- Corretto il telefono che richiedeva nuovamente l'approvazione all'avvio dopo la perdita dell'accesso salvato.
- Corretti i telefoni che sembravano connessi durante il riavvio del PC, con ogni messaggio che andava in timeout.
- Corretta la disconnessione definitiva dei telefoni associati quando il PC non riusciva a leggere la propria identità di connessione.
- Corretto il controllo lento di un singolo percorso file che bloccava tutte le altre richieste del telefono.
- Corretto lo scorrimento verso l'alto nelle conversazioni lunghe che si bloccava durante il caricamento dei messaggi meno recenti (#104).
- Corretta la conversazione che tornava verso il basso scorrendo verso l'alto sul telefono durante una risposta in streaming.
- Corrette le icone sovrapposte nelle schede dei file e le notifiche ripetute di errore di download.

## v1.2.4 - 2026-10-17

Aggiornamento che include il controllo delle sessioni degli agenti e l'assegnazione di modelli di fallback, la preparazione automatica dei worktree, l'ottimizzazione dell'output dell'harness e miglioramenti generali delle prestazioni.

### 1. Miglioramenti dell'harness: riduzione dell'output, stili più puliti e stabilizzazione generale

- I resoconti di completamento dell'agente e le schede delle domande sono stati semplificati, riducendo l'output degli strumenti Git, ricerca e GitHub per risparmiare token.
- È stata stabilizzata la pulizia dei processi di shell in background e degli strumenti esterni, migliorando i criteri di rilevamento degli agenti che non rispondono durante attività prolungate.

### 2. Miglioramenti agli strumenti di generazione multimediale

- È stata aumentata la stabilità della generazione di immagini ChatGPT, aggiunto il supporto per gli sfondi trasparenti e consentito di bloccare i modelli preferiti in base al tipo di supporto.

### 3. Assegnazione di modelli di fallback per gli agenti

- Aggiunto il supporto per i modelli di fallback che subentrano in ordine se il modello principale fallisce, consentendo di specificare direttamente un modello all'avvio dei sotto-agenti (#86).

### 4. Miglioramenti dei worktree

- Aggiunta l'installazione automatica dei pacchetti e la configurazione dell'ambiente alla creazione di un nuovo worktree, migliorando la reattività del menu dei branch.

### 5. Stabilizzazione delle chiamate agli strumenti per provider

- Risolti gli errori nell'elaborazione del pensiero di Claude su Antigravity, aggiunto il monitoraggio dell'utilizzo e rafforzata l'affidabilità di ragionamento e chiamate agli strumenti sui gateway personalizzati (#79, #94, thanks @22nsuk and @sukjong2002).
- Stabilizzate la connessione e i tentativi di Antigravity, migliorando l'esecuzione degli strumenti negli ambienti compatibili con Cursor e OpenAI.
- Aggiunta la possibilità di verificare lo stato dei provider registrati sul PC direttamente dalle finestre SSH remote (#77, thanks @22nsuk).
- Migliorata la compressione delle richieste Anthropic e ChatGPT con fallback sicuro per anticipare l'inizio della risposta.

### 6. Rinnovo della gestione delle sessioni degli agenti

- Modificato in modo che gli agenti completati rimangano nel pannello per 1 ora, ripristinando il riepilogo del conteggio delle attività per stato e gli avvisi di attesa.

### 7. Gestione delle sessioni da parte dell'agente Lead

- Aggiunta la possibilità per l'agente Lead di visualizzare l'elenco e i contenuti delle altre sessioni e gestirle direttamente inviando messaggi, annullando o eliminando le sessioni.

### 8. Ottimizzazioni delle prestazioni remote e desktop

- Le riconnessioni remote recuperano rapidamente solo i contenuti persi, migliorando la fluidità dello streaming e la velocità di cambio sessione su dispositivi mobili.
- Consentita la riapertura immediata delle 2 sessioni più recenti su dispositivi mobili e risolto il blocco nella schermata di avvio.
- Ottimizzati pannelli desktop, barra laterale, cambio sessione ed editor e schermate delle impostazioni per un'apertura più rapida e transizioni più fluide.

### 9. Miglioramenti al download dell'app remota

- Aggiunto il download in formato ZIP di cartelle escludendo i file non necessari nella web app remota ed estesa la gamma di file scaricabili tramite collegamenti nella conversazione.
- Migliorato il salvataggio dei file su dispositivi mobili e l'attivazione delle notifiche (il salvataggio dei file su Android/iOS si applica dopo l'aggiornamento dell'app).

### 10. Altre correzioni di bug e miglioramenti minori

- Rimossi i limiti di chiamata e di frequenza sulle connessioni ai modelli remoti SSH (#101).
- Ripresa automatica dei Goal in pausa dopo il ripristino dell'utilizzo e risolti diversi bug nel pannello delle modifiche e nella visualizzazione dello stato dei comandi.
- Risolto il blocco del browser interno durante l'accesso a Google e i controlli bot (#102).

## v1.2.3 - 2026-10-16

Dal lancio, Mixdog è stato utilizzato da molti più utenti di quanto ci aspettassimo, e ve ne siamo davvero grati. Alcune parti sono ancora instabili e le stiamo correggendo il più rapidamente possibile. Le vostre segnalazioni e pull request hanno plasmato gran parte di questo rilascio. In caso di problemi, fatecelo sapere da **Impostazioni → Informazioni → Feedback**.

Prima volta con il ragionamento automatico? Un piccolo modello di valutazione sul tuo PC stabilisce lo sforzo di ragionamento del modello per ogni messaggio e passaggio. Per scoprire come funziona e come si è comportato su Terminal-Bench 2.1, consulta [Sforzo di ragionamento automatico](https://github.com/tribgames/mixdog/blob/main/docs/auto-reasoning-effort.md).

Aggiunti lo spostamento di una chat in un worktree dall'isola del campo di input, uno streaming di testo più fluido e un servizio in background più rapido e affidabile.

### Nuove funzionalità

- **Worktree dall'isola** — Aggiunto un segmento di branch all'isola del campo di input che sposta una chat in un worktree, trasferendo o lasciando le modifiche senza commit.
- **Schede delle domande** — Aggiunta una scheda per le domande poste da un agent, nell'app desktop e nella TUI.
- **`/btw`** — Aggiunto `/btw` per porre una domanda rapida senza interrompere l'attività corrente.
- **Strumento di sessione** — Aggiunto uno strumento che consente all'agent di rinominare, compattare, creare fork e spostare la sessione corrente (#14, thanks @hyeon1035298).
- **Più PC su Android** — Aggiunta la possibilità di passare da un massimo di 16 PC salvati nell'app Android (#83, thanks @yupguni).
- **Ripristino modifiche interrotte** — Aggiunto un pannello di ripristino che mostra le modifiche ai file interrotte da un arresto anomalo e le ripristina o le elimina in modo sicuro (#60, thanks @22nsuk).

### Modifiche

- Modificate le risposte in streaming in modo che appaiano in modo fluido man mano che vengono scritte anziché a scatti riga per riga.
- Modificate l'uscita, le nuove chat e il pannello Modifiche per rispondere molto più rapidamente.
- Modificati gli schemi degli strumenti MCP per essere convertiti per ciascun provider, in modo che gli strumenti funzionanti in altre app funzionino anche in Mixdog; uno strumento non funzionante viene saltato con una notifica.
- Modificati i totali di utilizzo affinché rimangano nascosti quando un provider non ha segnalato l'utilizzo per ogni chiamata (#90, #91, thanks @22nsuk).
- Modificato lo spostamento delle modifiche in un worktree per rifiutare i file ignorati da Git in status, in modo che nessuna modifica vada persa.
- Modificati i backup delle impostazioni affinché rimangano associati a ciascun profilo, in modo che le impostazioni di un profilo non vengano mai sovrascritte da un altro.
- Sostituita la striscia di versioni di Visualize con un menu Versioni e aggiunti la ridenominazione delle schede con doppio clic e l'evidenziazione dei comandi slash.
- Sostituite le icone dei provider con i loghi ufficiali.
- Modificato il ragionamento automatico per l'esecuzione anche sui percorsi di accesso a ChatGPT.

### Correzioni di bug

- Corretto l'errore HTTP 400 dei modelli Claude su Antigravity dovuto agli schemi degli strumenti (#80, thanks @ProofPage).
- Corretto il pulsante Nuovo branch nella chat che non eseguiva alcuna operazione (#85, thanks @oh1701).
- Corretti gli agent appena avviati che non vedevano gli strumenti MCP al loro primo turno (#88, thanks @oh1701).
- Corretto il blocco del servizio in background durante l'eliminazione delle sessioni e la ricomparsa delle sessioni eliminate o delle relative schede.
- Corretto il problema per cui a volte il database rimaneva aperto dopo l'uscita dall'app.
- Corretto il primo messaggio dopo aver cambiato il modello di una chat che non riusciva con "Session state changed unexpectedly".
- Corretto il pulsante Indietro di Android che non chiudeva il pannello laterale destro.
- Corretto il nome del branch dell'isola che appariva in ritardo spostando il layout e le righe della shell che sfarfallavano al completamento del comando.
- Corretto il pannello laterale che rimaneva aperto dopo la chiusura dell'ultima scheda e il pannello Visualize che rimaneva compresso all'apertura di un elemento visivo.
- Corretti gli interruttori dei provider per sviluppatori che risultavano disattivati dopo l'attivazione e gli errori dei provider personalizzati che mostravano messaggi interni.
- Corretto il salto della trascrizione quando il campo di input modificava la propria altezza.

### Altro

- Corretto un errore di compilazione desktop (#89, thanks @22nsuk).

## v1.2.2 - 2026-10-14

Aggiunti l'accesso OAuth esplicito per MCP, il cambio modello sul posto e un banner di quota a riga singola.

### Nuove funzionalità

- **Accesso MCP** — Aggiunto l'accesso OAuth esplicito per i server MCP con stato, finestra di dialogo condivisa, incolla remoto e comandi TUI (#74, thanks @oh1701).
- **Cambio modello sul posto** — Aggiunta la possibilità di cambiare il modello di una chat senza avviare una nuova sessione e Fork nel menu di sessione (#73, #52, thanks @grapefruit0205).
- **Banner di quota** — Aggiunto un banner a riga singola sopra il campo di input al raggiungimento di un limite; Riprendi programma la prossima esecuzione all'orario di azzeramento.
- **Menu file** — Aggiunto un conteggio file sull'isola che tiene traccia delle modifiche di sessione non salvate, con Mostra modifiche ed Elimina cronologia.
- **Dimensione testo della chat** — Aggiunta un'impostazione per dispositivo per la dimensione del testo della chat.

### Modifiche

- Modificati i tentativi dei provider affinché rispettino limiti e tempi di attesa specifici di ciascun provider, mostrando il tempo rimanente e l'opzione di annullamento.
- Modificati i messaggi di errore per indicare la causa e il passaggio successivo, nascondendo Riprova quando riprovare non è utile.
- Modificati i comandi della shell per rimanere in primo piano per 10 secondi per impostazione predefinita, fino a 30 secondi, prima di passare in background.
- Regolati l'app desktop, il ragionamento automatico e il servizio in background per ridurre polling, rendering e memoria nelle sessioni lunghe.

### Correzioni di bug

- Corretto il blocco di uno o due secondi del servizio in background ogni 30 minutes.
- Corretta la perdita delle notifiche di completamento degli agent quando veniva annullato un turno che aveva già prodotto output.
- Corretta l'isola del campo di input che mostrava gli agenti in esecuzione come inattivi o completati.
- Corretto il blocco del passaggio tra sessioni durante l'attesa della scansione delle modifiche di altre sessioni.
- Corretta l'uscita delle finestre di dialogo della pagina del browser dal riquadro, il mancato completamento della conferma di uscita e il malfunzionamento delle scorciatoie di copia del browser.
- Corretto il fallimento del caching dei prompt sui provider Responses personalizzati e la mancata corrispondenza dei progetti di sessione ereditati nella barra laterale (#70, #75, thanks @sukjong2002).
- Corretto lo sfarfallio delle tabelle in streaming, il rimbalzo della trascrizione durante l'attività di un turno e la persistenza della scheda quota dopo il cambio di provider.

### Altro

- Rimossi gli helper non utilizzati (#67, thanks @22nsuk).

## v1.2.1 - 2026-10-14

Aggiunta l'importazione di conversazioni da Codex e Claude Code, il provider Command Code e le menzioni di skill con `$`, e corretta l'osservazione dell'input di Computer Use, gli script di skill, il ragionamento automatico e diversi problemi di sessione.

### Nuove funzionalità

- **Importa conversazioni** — Aggiunta l'opzione Impostazioni > Generale > Importa conversazioni per trasferire le chat di Codex e Claude Code da questo PC in Mixdog.
- **Command Code** — Aggiunto Command Code come provider che accede con il tuo account Command Code.
- **Criteri di cambio account** — Aggiunte le opzioni Manuale, Cambia al limite e Più margine prima per i provider con più account.
- **Menzioni di skill con `$`** — Aggiunto `$` nel campo di input e nella TUI per selezionare una skill e applicarla a quel messaggio.
- **Barra di utilizzo di 5 ore** — Aggiunta un'opzione nel menu di utilizzo che mostra una barra di 5 ore accanto al periodo più lungo sulla barra laterale (#66).
- **Schede di feedback di Visualize** — Aggiunte schede nel campo di input per pin, selezioni e regolazioni in coda di Visualize, nonché pin su immagini, fotogrammi video e aree trascinate.
- **Chiudi Goal** — Aggiunto un pulsante per chiudere un Goal completato.

### Modifiche

- Modificati i server MCP dei plugin Claude Code e Codex per connettersi automaticamente senza abilitazione manuale e aggiunto il caricamento delle skill dei plugin (#58).
- Modificato l'elenco delle sessioni per caricare da database locale e cache in modo da aprirsi più rapidamente.
- Modificate le skill sui server SSH per instradare le chiamate ai modelli tramite il tuo PC, evitando credenziali sul server.
- Modificate le menzioni di file con `@` per elencare prima le cartelle.
- Modificate le icone di Muse Code e MiMo con icone dedicate.
- Modificate le miniature delle immagini inviate per caricarsi come anteprime ridotte sul PC e sui telefoni associati.
- Regolato il caricamento degli strumenti MCP, le ricerche di file e il salvataggio degli account per non bloccare più il servizio in background nelle sessioni lunghe.
- Regolato l'indicatore di avanzamento di Goal per mostrare sempre cinque celle.
- Regolata l'isola del campo di input posizionandola 12px sopra la scheda prompt e ripristinate le righe di attività degli strumenti a 14px.

### Correzioni di bug

- Corretto il blocco di Computer Use su "foreground input observation is unavailable"; l'input mancato conta come input utente, l'osservazione si ripristina autonomamente e la diagnosi indica la causa (#66).
- Corretto il blocco infinito su "Connessione…" durante l'aggiunta di un server SSH nell'app installata includendo il lockfile del server (#69, grazie a @victorwon2001).
- Corretto l'errore per cui i collegamenti nella chat aprivano il browser integrato su una pagina `about:blank` vuota anziché sul collegamento (#63).
- Corretti gli script di skill inclusi, compreso il validatore di skill, che fallivano su alcune installazioni e shell (#62).
- Corrette le nuove attività che ricordavano un flusso di lavoro eliminato in modo da avviarsi su Default (#64).
- Corretto il mancato funzionamento del ragionamento automatico sui percorsi Claude in 1.2.0 e il timeout delle valutazioni successive causato da una valutazione lenta.
- Corretto il mancato elenco dei modelli per i provider Gemini, Anthropic, OpenAI e compatibili con OpenAI quando la chiave veniva inserita dopo l'avvio.
- Corretto l'invio di un secondo messaggio subito dopo l'avvio di una nuova attività che apriva una sessione separata.
- Corretto lo scorrimento rapido verso l'alto sui telefoni che si arrestava bruscamente per poi saltare in alto al tocco successivo.
- Corretta la chiusura immediata dell'editor di ridenominazione per le sessioni presenti sia in una cartella di progetto che in Recenti.
- Corretta la visualizzazione dell'immagine errata nelle miniature di conversazioni ripristinate con più immagini.
- Corretti i comandi hook che ereditavano le impostazioni di runtime interne di Mixdog.
- Corrette le esecuzioni headless, come le chiamate ai modelli da script di skill, che non riuscivano a usare Muse Code o MiMo.
- Corretta la mancata comparsa della finestra di conferma durante la rimozione di un server MCP o plugin.
- Corretto il mancato caricamento del runtime ONNX su PC Windows sprovvisti del runtime Visual C++ includendo tale runtime nell'applicazione.

### Altro

- Revisione delle traduzioni in tutte le 11 lingue.
- Rimossi gli helper non utilizzati e formattati i test desktop (#68, grazie a @22nsuk).

## v1.2.0 - 2026-10-13

Questa versione introduce il pannello delle modifiche e le schede delle modifiche per turno con controlli di annullamento e riapplicazione per turno, mantiene visibile la cronologia precedente dopo la compattazione e aggiunge uno strumento di visualizzazione integrato per mockup interattivi e diagrammi. I flussi di lavoro remoti si espandono con connessioni SSH ai server, sessioni isolate con Git worktree, gestione dei comandi shell in background e download diretto di file sui telefoni associati. L'interfaccia offre inoltre un contrasto maggiore, uno scorrimento più fluido sui dispositivi mobili e una gestione flessibile delle sessioni.

### Nuove funzionalità

- Dopo la compattazione di una conversazione, i messaggi precedenti, le schede degli strumenti e i diff rimangono leggibili sopra un separatore "Conversazione compattata" invece di scomparire. Vengono conservati solo per la visualizzazione (mai inviati al modello), si ricaricano scorrendo verso l'alto dopo il riavvio, utilizzano fino a circa 32 MB per sessione (con eliminazione progressiva dei più vecchi), filtrano i valori sensibili come il resto della cronologia e vengono eliminati insieme alla sessione; le sessioni continuate collegano la cronologia precedente senza duplicarla. Annullamento, riapplicazione e ripetizione non sono disponibili per i turni precedenti alla compattazione.
- Il nuovo pannello delle modifiche offre una vista a scorrimento unico con i diff di tutti i file modificati e schede laterali: la scheda "Modifiche" mostra tutti i file, mentre facendo clic su un file in una scheda di turno si apre solo la relativa scheda. Funziona senza Git tramite i record di modifica della sessione, evidenzia la sintassi, manda a capo le righe lunghe senza scorrimento orizzontale, comprime o espande i file facendo clic su qualsiasi punto della riga, apre i file in una scheda con `↗`, annulla le modifiche al file con `↶` e mostra i file esterni al progetto in sola lettura con il percorso completo nel tooltip. Chiudendo l'ultima scheda si chiude il pannello.
- Una scheda delle modifiche sotto ogni turno mostra il numero di file modificati, un riepilogo diff di +N −N righe, un pulsante per visualizzare le modifiche e l'elenco dei file modificati.
- Le schede degli strumenti riprogettate mostrano le modifiche apportate da ogni singola modifica anziché il totale cumulativo del turno, visualizzate nella stessa vista diff del pannello delle modifiche, e mostrano righe aggiunte ed eliminate mentre lo strumento è ancora in esecuzione.
- Uno strumento integrato di visualizzazione genera mockup di progetto e diagrammi inline (Mermaid, SVG, ECharts, HTML e Markdown) in schede dedicate del pannello laterale. È possibile esaminare elementi, catturare errori di pagina, inserire feedback con puntine e selezioni dati per il messaggio successivo, confrontare e ripristinare versioni ed esportare design in formato PNG o PDF.
- Le sessioni con Git worktree consentono di lavorare su branch isolati senza interferire con l'ambiente di lavoro corrente. Un selettore di branch sopra il campo di input consente di scegliere o creare un nuovo branch worktree all'avvio di un'attività, con unioni protette che prevengono residui di conflitto.
- Connettiti a server remoti tramite SSH da Impostazioni > Connessione. Mixdog si installa automaticamente sul server, si apre in una propria finestra con un pannello delle porte con inoltro delle porte, esplorazione remota dei file e terminali, e inoltra le chiamate ai modelli tramite il PC senza salvare credenziali sul server.
- I telefoni associati possono ora scaricare e condividere i file prodotti dall'assistente e i contenuti multimediali generati direttamente dai collegamenti nella chat, con avanzamento del trasferimento, tentativi e annullamento (salvataggio in Download su Android e tramite pannello di condivisione su iOS; con il prossimo aggiornamento dell'app Android o build iOS) (#40). I telefoni associati sono inoltre rigorosamente limitati ai progetti registrati e ai file generati in quella sessione.
- I comandi shell in background possono essere interrotti direttamente dall'app o da remoto. I comandi terminati rimangono elencati fino alla chiusura invece di scomparire immediatamente, e il pannello delle attività nel campo di input si espande inline per mostrare i comandi in esecuzione insieme agli agenti con token cumulativi e chiamate agli strumenti.
- Sposta una sessione in un altro progetto dal menu laterale o tramite trascinamento senza spostare la cartella sul disco; le sessioni nelle sottocartelle e nei worktree di un progetto vengono raggruppate automaticamente sotto tale progetto.
- I pannelli laterali sui telefoni (browser, terminale, modifiche e anteprima) utilizzano la stessa intestazione del PC, completa di schede, menu per cambiare pannello e pulsante di chiusura. Nel browser del telefono, `+` apre una nuova scheda nel pannello laterale di quella sessione, e le schede si alternano e si chiudono esattamente come su PC (richiede l'app PC aggiornata).
- Le immagini inviate nella chat mantengono le anteprime dopo il riavvio e le schede dei file HTML e di visualizzazione mostrano un'anteprima reale della pagina renderizzata localmente in un ambiente isolato senza accesso alla rete per i file del progetto.
- Il campo di input elenca gli agenti in esecuzione nello stesso formato della finestra degli agenti e nasconde automaticamente la sezione shell quando non ci sono comandi in background attivi.
- La chiusura dell'ultima scheda di terminale, browser o file chiude automaticamente il pannello laterale e la riapertura del terminale avvia una nuova scheda pulita (basato su #49 di @moveju112).
- Le cartelle dei progetti e le sezioni della barra laterale rimangono aperte per impostazione predefinita e ricordano lo stato compresso, mentre selezionando una sessione in una cartella compressa la si apre automaticamente. Le sessioni possono anche essere riordinate tramite trascinamento o ordinate per attività recente.
- L'app Android può ora cercare aggiornamenti in background, scaricare, verificare le firme e installare nuove versioni direttamente (con il prossimo aggiornamento dell'app Android).
- Il ragionamento automatico può ora essere configurato individualmente per route di modello nelle impostazioni del percorso e disabilitato per le automazioni con `+noauto`. In Impostazioni > Connessione, è inoltre possibile assegnare soprannomi locali personalizzati ai dispositivi remoti associati.

### Modifiche

- Colori di accento più nitidi e maggiore contrasto del testo; le intestazioni delle schede degli strumenti e dei turni utilizzano un grigio sobrio con riquadri solo contorno; il codice inline viene mostrato come chip grigi e le citazioni con una barra a sinistra; il testo selezionato e i numeri di riga dei diff raggiungono un contrasto di 4.5:1 in entrambi i temi.
- Il cassetto laterale si apre senza ombreggiatura e oscura lo schermo sottostante del 40%.
- Il selettore di branch e worktree sopra il campo di input compare solo nei progetti Git e solo prima dell'inizio della conversazione.
- Il conteggio dei file modificati nel campo di input ora copre l'intera sessione anziché azzerarsi dopo ogni turno.
- Il selettore di visualizzazione è stato rimosso dall'intestazione del pannello; le visualizzazioni si aprono automaticamente o dalla relativa scheda nella conversazione.
- L'anello del contesto si apre solo al clic e non più al passaggio del mouse (#48).
- Sui telefoni, il tasto Invio inserisce un'interruzione di riga; l'invio avviene tramite il pulsante.
- I messaggi sfumano gradualmente sotto il campo di input anziché essere tagliati bruscamente.
- I file esterni al progetto mostrano il loro nome con il percorso completo nel tooltip anziché un badge.
- Scorrimento più fluido, in particolare su Android: la conversazione viene ridisegnata al massimo una volta per fotogramma, l'indicatore di caricamento si anima sulla GPU, la posizione di scorrimento viene salvata all'arresto, i tocchi non vengono più bloccati e la dissolvenza non ridisegna l'intero elenco.
- Le chiamate agli strumenti MCP applicano timeout di esecuzione (120 secondi per impostazione predefinita) senza bloccarsi né ritentare richieste annullate, segnalano arresti anomali dei processi stdio con dettagli sull'errore e supportano la paginazione per elenchi estesi di strumenti.
- Pulizia automatica delle sessioni inattive viene eseguita prima che i completamenti in background riattivino la conversazione.
- Su macOS, l'avvio dell'applicazione desktop aggiunge le directory di Homebrew a `PATH` senza eliminare le voci esistenti.
- Il terminale remoto su dispositivi mobili include una barra dei tasti dedicata con modificatori e tasti di navigazione (con il prossimo aggiornamento dell'app Android o build iOS).

### Correzioni di bug

- Toccando un collegamento nella chat si apriva un browser interno vuoto; la pagina ora si carica correttamente e sui telefoni il browser si apre a schermo intero (#41).
- L'indicatore di pensiero rimaneva in inglese fino al caricamento della lingua dell'applicazione; corretta l'animazione di scintillio sui telefoni.
- La scheda del turno, il campo di input e il pannello delle modifiche potevano mostrare conteggi discordanti dei file modificati.
- Il primo scorrimento verso l'alto nelle conversazioni lunghe poteva causare salti visivi.
- La chiusura dell'ultima scheda del terminale creava una nuova scheda con sfarfallio (#49).
- La lettura dei file non restituisce più contenuti obsoleti né indica intervalli di righe non effettivamente consegnati, anche quando un file di grandi dimensioni viene riscritto sul posto con le stesse dimensioni (#54, grazie a @22nsuk).
- Il salvataggio dei file e il ripristino batch preservano la codifica del testo, rifiutano i salvataggi con perdita, proteggono i buffer modificati durante i conflitti di lettura e tracciano le scritture batch mantenendo autorizzazioni e maiuscole/minuscole dei percorsi (#39, grazie a @22nsuk).
- Su macOS, `Cmd+Up` e `Cmd+Down` spostano il cursore all'interno dei campi di testo anziché attivare le scorciatoie dell'area di lavoro.
- I file di configurazione e di stato che iniziano con un indicatore dell'ordine dei byte (BOM) vengono caricati correttamente anziché fallire o reinizializzarsi.
- L'accesso con OpenAI conserva l'elenco completo dei modelli disponibili anziché nascondere inavvertitamente modelli validi.
- Su Linux, l'incollaggio o la lettura di un'immagine provocava l'arresto anomalo del servizio in background di Mixdog e annullava il turno in esecuzione; le immagini ora passano attraverso una build della libreria di immagini funzionante per tale ambiente (#56, #57, grazie a @cronoboris).
- Dopo una chiusura anomala di Mixdog (arresto di Windows, programma di installazione, chiusura da Gestione attività), l'app poteva fallire ogni operazione con l'errore "daemon session endpoint is unavailable" e non mostrare alcuna chat fino alla rimozione di un file di blocco residuo; ora riconosce il blocco obsoleto e si ripristina autonomamente. Anche un file illeggibile nella cartella temporanea non blocca più l'avvio del servizio in background e, qualora non riesca comunque ad avviarsi, i dettagli dell'errore mostrano la causa effettiva e la posizione dei log.

### Altro

- Revisione delle traduzioni per stringhe nuove e modificate in tutte le 11 lingue supportate.
- Pubblicazione dei risultati grezzi di valutazione per DeepSeek V4.1 Flash su Terminal-Bench su 89 attività nel confronto tra Mixdog e DSH (#43), e aggiunta del preset di valutazione completo di GPT-6.1 Sol.
- Icone dell'applicazione mobile aggiornate per uniformarsi al design in titanio della versione desktop (con il prossimo aggiornamento dell'app Android).

## v1.1.2 - 2026-10-12

L'avviso «Novità» ora compare dopo un aggiornamento anche se l'archiviazione locale dell'app è andata persa, attende la chiusura del benvenuto o del tour iniziale e non ricompare più dopo un downgrade.

La guida iniziale non ricompare più per gli utenti esistenti dopo la perdita dell'archiviazione locale o un aggiornamento dell'app.

L'utilizzo di Muse Code e MiMo ora appare in una riga dedicata nella barra laterale invece di essere mostrato come Grok.

La velocità Ultrafast è mostrata in arancione sulle etichette dei modelli, comprese le righe degli agenti nel pannello laterale.

Nell'isola del campo di input, un clic sul segmento dei file apre l'elenco dei file modificati nel pannello laterale destro quando sono cambiati più file (con un solo file modificato si apre ancora il suo diff). Anche i segmenti degli agenti e della shell aprono i loro elenchi nel pannello laterale, nel formato della barra laterale Agenti e navigabili con la tastiera.

Le righe degli strumenti non mostrano più il riflesso luminoso durante l'esecuzione.

Aggiungere un server MCP dalla finestra di aggiunta ora lo crea, e un nome già esistente viene rifiutato invece di sovrascrivere il server esistente.

Su Linux, «Consenti» per l'accesso di input di Computer Use ora verifica l'accesso reale a `/dev/uinput`, lo ripara quando serve e spiega cosa fare se continua a fallire: uscire e rientrare, aggiungere il proprio utente al gruppo `input` o abilitare il modulo uinput mancante (#32).

## v1.1.1 - 2026-10-12

Continuare una sessione dopo aver cambiato il suo modello ("Continua in <modello>") e riprovare un turno non riuscito ("Riprova") non falliscono più con "submit options contains an unsupported field."

Muse Code (Meta) è disponibile come provider in abbonamento: accedi con un codice dispositivo nel browser e consulta direttamente in Mixdog l'utilizzo continuo e settimanale.

L'accesso a MiMo (Xiaomi) è disponibile in Impostazioni → Opzioni sviluppatore, insieme a Cursor e Antigravity (disattivato per impostazione predefinita).

La nuova impostazione "File di istruzioni" in Impostazioni → Generali può includere automaticamente nelle nuove sessioni le regole di AGENTS.md / CLAUDE.md delle cartelle personali (~/.codex e ~/.claude) e della cartella del progetto. Puoi scegliere AGENTS.md, CLAUDE.md, Tutti o Disattivo. È disattivata per impostazione predefinita; poiché questi file sono considerati attendibili come istruzioni, attivala solo per i repository di cui ti fidi.

Daybreak Blue è ora un interruttore per percorso sotto "Ragionamento automatico" sui modelli che lo supportano, in base all'elenco dei modelli del provider. Il modello Blue separato è stato ritirato e i percorsi esistenti passano a un modello supportato con Blue attivato.

- Il valutatore del ragionamento automatico v6 si installa automaticamente dopo l'aggiornamento. È EmbeddingGemma 2 messo a punto esclusivamente per valutare lo sforzo di ragionamento e valuta sia le richieste sia i passaggi degli strumenti degli agenti. Sugli stessi 12,029 elementi di test riservati è più accurato di Jev 1.13 (livello esatto 78,5% contro 72,7%; scarto di due o più livelli 0,6% contro 1,4%) e decide in circa 115 ms sul tuo PC. Dettagli: `docs/auto-reasoning-effort.md`

Il ragionamento automatico ora appare come "Auto" ovunque vengano mostrati modello e sforzo, inclusi la barra laterale degli agenti, i workflow, le pianificazioni e i webhook. La riga di stato del lavoro mostra lo sforzo effettivamente scelto da Auto, tradotto nella tua lingua (ad esempio "Sta pensando (medium)").

L'isola sopra il campo di input è stata ridisegnata. Gli obiettivi mostrano un'icona di stato, indicatori di avanzamento per attività e "In corso"; agenti, shell e file modificati vengono conteggiati separatamente con icone proprie; e gli agenti in attesa della tua approvazione mostrano "In attesa di approvazione" e un conteggio "Azione richiesta" invece di sembrare occupati. Facendo clic su un agente si apre la sua sessione, il tempo trascorso dell'agente viene ora calcolato dal turno corrente anziché dalla creazione e l'isola resta visibile brevemente al termine del lavoro invece di sfarfallare. Anche il pannello Agenti segnala gli agenti in attesa di approvazione.

I tuoi messaggi non mostrano più "da questo PC"; l'attribuzione del dispositivo compare solo sui messaggi inviati da altri dispositivi.

La finestra Utilizzo si apre subito con le ultime cifre mentre i dati più recenti si aggiornano in background.

L'aggiornamento automatico di macOS ora funziona. Le versioni precedenti non includevano il feed di aggiornamento per macOS, quindi le installazioni su Mac non potevano aggiornarsi da sole.

L'avviso delle novità dopo l'aggiornamento non va più perso se non riesce a comparire; viene segnato come visto solo dopo essere stato effettivamente mostrato.

La pagina delle impostazioni di Connessione non salta più all'apertura e il pulsante "Usa" di "Crediti di reset" sul telefono è più compatto.

I percorsi degli strumenti come /C:/… sono ora accettati, edit accetta old_str / new_str come alias, più percorsi uniti in un'unica stringa vengono compresi (all'interno del progetto) e i messaggi di errore sono più chiari.

I comandi shell in background di lunga durata, come i server di sviluppo, non bloccano più i nuovi comandi shell.

I file temporanei vengono ripuliti in modo più sicuro e le nuove attività non vengono più segnalate come fallite quando a non essere salvato è solo il titolo automatico.

Mixdog Desktop ora è disponibile su Linux come AppImage o pacchetto .deb, per x86_64 e arm64 (glibc 2.31 o successiva: Ubuntu 20.04, Debian 11 e versioni più recenti), e si aggiorna automaticamente. Su GNOME con Wayland, Computer Use cattura gli screenshot tramite l’estensione GNOME Shell di Mixdog inclusa, mostra il suo indicatore «in uso» nella shell senza togliere il focus alla finestra controllata e si interrompe con Ctrl+Alt+Esc; dopo la prima installazione dell’estensione, esci e rientra una volta.

Mixdog per Android 0.1.12 offre un nuovo abbinamento: sul PC apri Impostazioni > Connessione > Telefono, scansiona il codice QR per installare l’app, poi inserisci nell’app il codice di 6 cifre mostrato lì e consentilo sul PC. Corregge inoltre la casella del messaggio nascosta dalla tastiera su Android 15.

## v1.1.0 - 2026-10-11

- Una nuova opzione Telefono in Impostazioni > Connessione mostra un codice QR per installare l'app mobile Mixdog (disponibile su iPhone tramite la beta di TestFlight e su Android come APK). Dopo l'installazione, l'abbinamento si completa inserendo un codice a 6 cifre nell'app e approvandolo sul PC desktop.

- L'app web può ora ricevere notifiche push da tutti i PC abbinati, tenendoti aggiornato sul completamento delle attività e sulle risposte del modello su tutti i tuoi computer.

- I file Markdown offrono ora le visualizzazioni Anteprima, Rich e Sorgente, complete di sommario e anteprima affiancata. L'editor rich salva le modifiche direttamente nel file preservando frontmatter, interruzioni di riga e formattazione intatta, con rilevamento dei conflitti e copie di backup in caso di modifiche esterne.

- I progetti registrati nella barra laterale delle sessioni sono ora organizzati in cartelle sopra le sessioni recenti, mostrando le conversazioni più recenti e un pulsante per avviare un'attività in quel progetto. Categorie e cartelle possono essere riordinate tramite trascinamento, e i menu contestuali con tasto destro permettono di aprire, rinominare, aggiungere ai preferiti, archiviare, eliminare o ereditare le sessioni.

- Il supporto dell'app desktop torna sui Mac con processore Intel (macOS x64) senza dipendenze ONNX. La memoria conserva la ricerca lessicale, mentre la ricerca semantica locale e il ragionamento automatico vengono esclusi sull'hardware Intel.

- Salva con nome non sovrascrive né elimina più il file di destinazione esistente se il download non riesce. La rimozione di un dispositivo abbinato da Impostazioni > Connessione viene ritentata automaticamente alla riconnessione se il relay non era temporaneamente disponibile.

- La lettura e la modifica dei file associano il riutilizzo della cache e gli indici di intervallo a versioni esatte e verificate dei file. L'eliminazione o l'applicazione di patch a file superiori a 8 MiB in apply_patch limita l'uso della memoria anziché leggere i file per intero, e i permessi di anteprima HTML locale rimangono rigorosamente limitati alla sessione di origine.

- I valori di configurazione predefiniti risiedono nel codice anziché nei file su disco: i file di configurazione memorizzano solo le modifiche personalizzate, consentendo alle impostazioni non toccate di adottare senza problemi i valori aggiornati nelle nuove versioni.

- L'uso delle risorse in background è notevolmente ridotto durante l'inattività, con meno verifiche del demone, monitoraggio dei file ottimizzato per la ricerca e riepiloghi giornalieri memorizzati nella cache per le statistiche d'uso.

- Shift+Enter inserisce in modo affidabile un'interruzione di riga nel campo di input dei messaggi anche dopo caratteri con tasto Maiusc, e la pressione di Invio non invia più prematuramente durante la composizione di testo coreano in un IME.

- Revisione della qualità delle traduzioni in tutte le 11 lingue supportate, correggendo le etichette dell'interfaccia e aggiornando le finestre di dialogo localizzate.

## v1.0.12 - 2026-10-10

- Il registro delle modifiche in Impostazioni > Informazioni elenca le note della versione installata;
  in v1.0.11 si fermava ancora a v1.0.10, sia nell'app desktop sia nella pagina web remota.

- Il registro delle modifiche è disponibile in ogni lingua dell'app e, dopo un
  aggiornamento, l'app mostra una sola volta le novità di quella versione.

- Il Ragionamento automatico è attivo per impostazione predefinita sui modelli supportati: ogni messaggio e
  ogni passo di uno strumento ottiene il livello di ragionamento di cui ha bisogno. Il suo modello viene scaricato
  in background al primo utilizzo anziché all'avvio, e la scheda Integrato
  mostra il modello e su cosa si basa.

- I link ai file in una conversazione si aprono accanto ad essa, nel pannello laterale, come schede. Un
  nuovo link sostituisce la scheda di anteprima, così i link non accumulano schede; una scheda
  viene mantenuta quando ci fai doppio clic, scegli Mantieni aperto o modifichi il file. Al
  massimo otto schede di file restano aperte. Impostazioni > Generale > Anteprima dei link disattiva
  questo comportamento.

- I file CSV e TSV si aprono come tabella modificabile: copia e incolla celle, aggiungi o
  rimuovi righe e colonne, salva con Ctrl+S e annulla o ripristina con Ctrl+Z
  e Ctrl+Y.

- I file PDF e Office (Word, PowerPoint, Excel) hanno l'anteprima nel pannello laterale.
  Le pagine Office si riaprono all'istante, e un link avvia la conversione del suo documento
  non appena ci passi sopra con il puntatore.

- Le conversazioni possono essere contrassegnate con la stella: i preferiti restano in cima all'elenco
  delle sessioni, e la stella compare quando passi il puntatore su una riga.

- La ricerca trova il testo nelle conversazioni passate. Una conversazione eliminata
  non lascia risultati di ricerca, in qualunque modo sia stata rimossa.

- Scorrere verso l'alto mentre una risposta è in streaming mantiene la posizione invece di tornare
  di scatto in fondo.

- Le azioni GitHub in una risposta sono raggruppate in un'unica scheda GitHub, e il ciclo
  dell'indicatore di ragionamento non salta più quando riparte.

- Gli account dei provider mostrano l'email di accesso, e collegare di nuovo lo stesso
  account mantiene il suo nome e la cronologia di utilizzo invece di aggiungere una nuova
  voce. La finestra di utilizzo non elenca più gli account che sono stati scollegati.

- Un prompt ripreso dalla coda nella bozza non ricompare più
  dopo un riavvio, e riaprire rapidamente l'app mantiene la conversazione
  modificabile invece di aprirla in sola lettura.

- Correzioni alle traduzioni: etichette errate come Git in italiano, Models in
  vietnamita ed Effort in cinese e giapponese ora vengono mostrate correttamente.

- Nell'interfaccia web per telefono, Invio inserisce un'interruzione di riga e il pulsante di invio
  invia.

- La Memoria si avvia sui profili Windows il cui nome della cartella utente non è composto da semplice
  ASCII.

- Aggiornamenti di sicurezza per le dipendenze image-size e js-yaml
  (CVE-2025-71329, CVE-2026-84375).

## v1.0.11 - 2026-10-08

- Il browser integrato mostra di nuovo le pagine sui display Windows con scala superiore al
  100%, invece di fallire con "Browser display did not recover after the
  page changed" (#8). Le pagine seguono anche le variazioni di scala del display, comprese le
  schede che in quel momento non erano visibili.

- I file Word, PowerPoint ed Excel (.docx, .pptx, .xlsx, .xlsm) possono essere
  allegati ai messaggi e alle automazioni, e il loro testo arriva a tutti i modelli.
  I tipi di file che non possono essere allegati ora lo indicano e inseriscono invece il percorso
  del file, mentre i file vuoti o che non sono veri PDF vengono rifiutati con
  un messaggio chiaro.

- I PDF e le immagini di una parte precedente della conversazione vengono ancora inviati al modello
  dopo il riavvio dell'app. I modelli senza supporto PDF nativo ricevono il
  testo del PDF. La lettura di un PDF di oltre 100 pagine restituisce come testo le prime pagine,
  mentre i PDF protetti da password o non validi restituiscono un errore chiaro invece di
  compromettere le richieste successive.

- Le immagini e i file restituiti dagli strumenti MCP arrivano al modello come immagini e file
  invece che come testo codificato grezzo; i contenuti multimediali non supportati o troppo grandi vengono descritti.

- I riepiloghi creati quando una conversazione lunga viene compattata ora includono i messaggi
  lunghi e segnalano le immagini e i file allegati.

- I modelli locali solo testo mantengono il testo dei documenti allegati, e le immagini
  precedenti diventano una breve nota invece di interrompere la conversazione.

- Il feedback, con screenshot opzionali, può essere inviato da Impostazioni > Informazioni,
  e lì si può leggere anche il registro delle modifiche.

- I messaggi recenti della conversazione possono essere trovati per significato nel recupero dalla memoria
  subito dopo essere stati salvati.

- I risultati di ricerca vengono riutilizzati solo finché sono ancora aggiornati (#7), e una
  ricerca di elenco file dopo una ricerca di contenuto restituisce i nomi dei file invece del
  contenuto precedente (#9).

## v1.0.10 - 2026-10-08

- I provider API personalizzati possono essere registrati in Impostazioni con adattatori di
  connessione specifici per provider.

- I codici QR per la connessione remota compaiono solo quando il relay è pronto, e le
  schede di associazione obsolete vengono rimosse.

- Gli alias dei modelli OpenRouter in rotazione possono essere selezionati e salvati per Principale
  e per gli agenti. Gli alias più recenti e i modelli stabili non vengono più nascosti per errore
  a causa dell'età del catalogo, delle anteprime più recenti o dei limiti di famiglia del selettore dei modelli.

- L'inizializzazione della patch nativa mantiene attivo il proprio processo finché la verifica è
  in sospeso, evitando un'uscita anticipata quando il precaricamento e la verifica si sovrappongono.

## v1.0.9 - 2026-10-07

- Le istruzioni comuni e di progetto arrivano a ogni nuova conversazione anche quando
  l'estensione Memoria non è installata o è disattivata; quell'interruttore ora
  riguarda solo gli strumenti di memoria e recupero. Il salvataggio di un'istruzione non
  attende più diversi secondi il modello di embedding, le istruzioni vengono inserite così
  come scritte senza ID interni, e possono arrivare a un totale di 32 KB.

- L'accesso a GitHub da Impostazioni, e ogni altra funzione che avvia un
  processo del terminale, funziona di nuovo nell'app desktop installata invece di
  fallire con "posix_spawnp failed". Un account GitHub aggiuntivo obsoleto memorizzato da
  gh non fa più sì che un accesso riuscito segnali "no account is signed in".

- Browser Use e Computer Use non chiedono più approvazione prima della loro prima
  chiamata in una sessione, e `setup set_first_use_approval` non esiste più.

- La scheda di approvazione degli strumenti corrisponde alle schede impilate sopra l'input: l'icona
  di avviso, il titolo e lo strumento stanno su una sola riga, il motivo sta sotto con
  solo il comando, il percorso o l'URL da approvare (niente riga della cartella né elenco
  degli argomenti), e Nega sta discreto accanto a Consenti.

- I nuovi modelli ricavano le loro capacità dai cataloghi dei provider invece di
  attendere un rilascio: modifiche dello sforzo a metà conversazione sul
  percorso ChatGPT, Fast mode e impostazioni della cache sul percorso API OpenAI, Fast mode su
  Claude e sforzo di ragionamento su xAI. GPT-6.1 Sol e Claude Sonnet 5.5 sono
  ora coperti, e l'interruttore Fast non compare più sui modelli Claude che
  non possono usarlo.

- Claude Sonnet 5.5 mostra di nuovo le sue note tra una chiamata di strumento e l'altra, e i modelli Claude
  Fable e Mythos possono usare la ricerca web ospitata.

- La versione del client che ogni provider si aspetta viene ricordata tra un'esecuzione e l'altra, così
  un riavvio o un avvio offline non ricade più su un vecchio valore integrato.

- Altri errori "conversation too long" da GLM, Kimi, Qwen, MiniMax, xAI e
  altri backend ora attivano la compattazione invece di terminare il turno, e un
  sovraccarico di Claude a metà risposta segue le stesse regole di nuovo tentativo e fallback di uno
  all'inizio di una risposta.

- Avvisi ed errori non si impilano più sopra l'input: le conferme dei comandi slash
  e gli errori di microfono, allegati e comandi appaiono come
  notifiche, e l'avanzamento del download della voce compare solo nella sua scheda in Impostazioni.
  Ogni errore ora si legge allo stesso modo, senza scheda riquadrata, e i download dei
  modelli locali mostrano una barra di avanzamento a tutta larghezza sotto la loro riga.

## v1.0.8 - 2026-10-05

- L'app macOS è firmata con un certificato Developer ID e notarizzata da
  Apple, così una copia scaricata si apre senza avviso di Gatekeeper e
  l'aggiornamento automatico di macOS può installare nuove versioni. Le richieste di microfono e AppleScript
  ora spiegano per cosa le usa Mixdog.

## v1.0.7 - 2026-10-04

- Browser Use sul telefono trasmette in diretta la pagina del desktop invece di
  aggiornare istantanee, e accetta lo stesso input di mouse, tocco, rotella, tastiera e
  IME del riquadro desktop. Quando un agente cede la pagina (per
  esempio un CAPTCHA), si apre anche sul telefono.

- L'attività degli strumenti nella trascrizione è più facile da scorrere: ogni riga inizia con un
  breve verbo, letture e ricerche mostrano i risultati per file, gli elenchi mostrano righe di
  file, i comandi stanno in un riquadro a parte, l'output di `git diff` viene reso come diff,
  e una pagina visitata dal browser ottiene una scheda che la riapre nel riquadro.

- Le notifiche di turno concluso arrivano prima, mostrano testo semplice invece di Markdown
  grezzo, terminano con una frase completa e non vengono più trattenute da
  lavori shell in background di lunga durata.

- Le sessioni usate di recente si aprono più velocemente dopo un riavvio e quando vengono rivisitate.

- Lo strumento setup può gestire account OAuth, opzioni sviluppatore, elementi fissati della barra
  attività e il server MCP di un plugin, e le richieste dalle sessioni a riquadri divisi vengono
  gestite. La finestra di pulizia automatica propria di un provider ora ha la precedenza su quella globale.

- Lo strumento Git si attiva ovunque sia installato `git`, senza installare
  un'estensione. Pianificazioni e webhook consegnano sempre alla sessione dell'app.

- L'interfaccia dell'app resta alla scala del 100%, le impostazioni salvate in un'altra finestra o
  nel terminale si applicano subito, e bordi, icone, spaziatura degli elenchi e
  ingressi delle finestre di dialogo sono più coerenti.

## v1.0.6 - 2026-10-03

- Le notifiche push sul telefono restano silenziose mentre l'app è in primo piano, seguono una
  sottoscrizione che il browser rinnova da solo, e l'interruttore si disattiva quando
  le notifiche sono bloccate nelle impostazioni di sistema.

- L'app per telefono non resta più sulla schermata di caricamento quando torna dopo
  un aggiornamento del relay; termina il caricamento non appena il desktop si riconnette, e
  un primo avvio veloce non salta più l'installazione del service worker dell'app.

- Su Android, il gesto indietro chiude il pannello o il menu aperto senza
  far lampeggiare la barra di navigazione.

- Le schede dell'area di lavoro, l'intestazione del pannello laterale e il pulsante di pulizia di Studio sono
  più compatti, e la scheda selezionata risalta in modo più chiaro.

- Le etichette di Utilizzo sono più brevi, la quota da azzerare viene espressa per ora quando
  resta meno di un giorno e non supera mai quanto rimane, e le traduzioni sono
  state rifinite in tutte le lingue.

## v1.0.5 - 2026-10-03

- L'app desktop può mostrare una notifica del sistema operativo, con un suono, quando un turno
  termina con la risposta finale, e la notifica riporta a quella
  sessione.

- Gli strumenti Office creano documenti docx, xlsx e pdf da HTML tramite un'unica
  sessione del browser condivisa.

- Utilizzo mostra stime del valore della quota e totali per sessione.

- Gli host di Browser e Computer Use sono più robusti: trasformazioni dei frame, privacy
  visiva, screenshot a riquadri e ripristino dopo gli errori.

- Il controllo della sintassi PowerShell non scambia più per cmdlet i frammenti verbo-trattino all'interno
  dei percorsi.

- `adm-zip` è aggiornato a 0.6.1 per CVE-2026-102282.

## v1.0.4 - 2026-10-01

- I selettori dei modelli si aggiornano non appena cambia un provider. Gli accessi OAuth
  tramite browser (OpenAI, Grok, Cursor, Antigravity) e i cambi di account ora
  ricaricano subito il selettore invece che dopo un riavvio, e un provider
  connesso, rimosso o cambiato in una finestra aggiorna anche ogni altra
  finestra desktop e il telefono associato.

- La chiusura della finestra non chiede più cosa fare. Le impostazioni offrono una scelta "Alla
  chiusura della finestra" tra nascondere nell'area di notifica (predefinito) e
  uscire completamente, l'icona nell'area di notifica è disponibile fin dall'avvio, e la
  richiesta di conferma di uscita nell'app non c'è più.

- Le righe degli agenti del workflow si leggono allo stesso modo ovunque: una riga senza modello
  fissato, inclusa Ricerca web, mostra "Predefinito", e i nomi degli agenti e le etichette
  dei modelli restano non tradotti. Le schede dell'area di lavoro non selezionate poggiano su una tenue base
  invece che su sottili divisori.

- Lo strumento Obiettivo e la skill goal-management descrivono gli Obiettivi come un elenco di attività
  per il lavoro approvato portato avanti tra più turni, ed escludono le pianificazioni ricorrenti e
  gli obiettivi che attendono per settimane eventi esterni.

## v1.0.3 - 2026-10-01

- La generazione di contenuti multimediali registra una riga di utilizzo per ogni lavoro su immagine o video con i
  token, le immagini, i secondi e il costo riportati dal provider, così i contenuti multimediali di Gemini,
  Antigravity, Codex e xAI compaiono nei totali di utilizzo e costo insieme
  ai modelli di testo. Le tariffe dei contenuti multimediali provengono dal catalogo prezzi pubblicato.

- Stop e Riprendi di Computer Use si ripristinano correttamente dopo una pulizia non riuscita: i worker
  inattivi vengono ritirati invece di andare in timeout, e uno Stop o Riprendi dell'utente
  cancella lo stato obsoleto "input not confirmed released".

- Le sessioni in attesa di lavori shell in background risultano in attesa anziché inattive,
  e l'indicatore dei lavori shell non mostra più i lavori di un precedente proprietario né perde
  gli aggiornamenti che arrivano durante un polling. Gli elenchi di sessioni e agenti evitano ridisegni
  superflui quando nulla è cambiato. Il grafico di utilizzo, le pagine della barra, le schede dell'area di lavoro,
  gli elenchi delle estensioni e le finestre di dialogo hanno uno stile rinnovato.

- Scansioni grep e read concorrenti identiche condividono un'unica scansione nativa, i risultati
  in cache vengono invalidati per percorso dopo le modifiche, e una patch annullata si ferma
  prima di scrivere altri file. La ricerca di code graph abbina i percorsi Windows
  indipendentemente da maiuscole, separatori, prefissi verbatim (`\\?\`) e UNC. Un
  hook pre-strumento che fallisce ora blocca lo strumento invece di lasciarlo eseguire.

- La skill del browser mantiene le pagine in background a meno che la pagina stessa
  sia il risultato da consegnare o l'utente debba agire su di essa. Lo sviluppo desktop
  (`npm run dev`) e gli script E2E diretti per Windows vengono eseguiti in un profilo isolato nuovo
  sulla porta CDP `9342`.

## v1.0.2 - 2026-10-01

- I pulsanti di copia della trascrizione possono scrivere negli appunti dalla finestra desktop
  attendibile. Il testo delle risposte, i blocchi di codice, l'output degli strumenti e i diff per file
  hanno una copertura di regressione per il testo copiato esatto, i nuovi tentativi e i contenuti variabili;
  le letture degli appunti e le autorizzazioni per le altre finestre restano bloccate.

- I comandi del modello e dello sforzo aprono il selettore del modello della conversazione corrente, e
  gli agenti disattivati mantengono il modello selezionato per loro. Il tutorial iniziale
  spiega la raccomandazione del modello Maintainer, e la diagnostica ora copre
  provider locali, funzioni integrate, voce e plugin mancanti o non validi.

- I link ai file di Windows gestiscono separatori codificati e percorsi con spazi o
  testo coreano. È possibile fare clic su una menzione di file la cui ricerca iniziale non è riuscita
  per riprovare. Seleziona tutto di Studio include ogni elemento della scheda, non solo
  le pagine già caricate.

- Computer Use mantiene allineati i riferimenti di acquisizione con le riletture dell'accessibilità,
  riassocia in sicurezza i controlli ricostruiti solo quando la loro identità osservata corrisponde,
  e attende mentre il desktop di input è bloccato invece di trattare il blocco come
  un errore dell'osservatore.

- Le schede dell'area di lavoro e il tutorial iniziale hanno uno stile più chiaro, la barra laterale
  delle sessioni parte aperta, e i gruppi di strumenti non mostrano più il badge aggregato di errore.
  Il testo delle istruzioni di progetto non viene più aggiunto al blocco dell'ambiente del prompt di sistema.
  I pacchetti pubblicati escludono i test di sviluppo annidati.

## v1.0.1 - 2026-09-30

- L'app desktop su Windows 11 ora si trova in una cornice di finestra Mica con una shell più
  calma e monocromatica: popup e pannelli si distinguono con l'ombra invece dei bordi,
  le selezioni non diventano più blu, e l'accento è riservato allo stato attivo. Il testo
  segue un'unica scala tipografica (da didascalie di 12px a titoli di pagina e cifre
  in evidenza di 20px), la scheda selezionata è una card in rilievo, i pulsanti distruttivi restano
  neutri finché non ci si passa sopra, e i grafici di utilizzo e contesto condividono un'unica palette.

- La chiusura della finestra chiede una sola volta se lasciare Mixdog in esecuzione nell'area di notifica o
  uscire completamente, e ricorda la risposta. L'uscita mentre un agente sta ancora
  lavorando chiede ogni volta.

- L'utilizzo dell'abbonamento mostra la quota di ciascun modello come area impilata sotto la
  linea del totale, e la sua card al passaggio segue il puntatore solo all'interno del grafico.

- La conversazione resta agganciata al suo ultimo messaggio quando una card cambia
  altezza durante lo scorrimento. I file SVG scritti da un agente compaiono come risultati immagine
  e si aprono nel visualizzatore di sistema, e gli agenti consegnano il lavoro visivo, come
  SVG o pagine HTML, come file salvati invece di incollarne il sorgente.

## v1.0.0 - 2026-09-30

- La Memoria non può più essere messa fuori uso da una ricostruzione del runtime. Un runtime di memoria
  ricostruito viene pubblicato con un nuovo tag di rilascio invece di sostituire i file
  che le app installate verificano, un nuovo runtime si installa accanto a quello in uso
  invece di eliminarlo mentre PostgreSQL è ancora in esecuzione da esso, e due
  processi che installano contemporaneamente non si cancellano più a vicenda il download. I
  deploy di sviluppo locale rifiutano di partire da un branch indietro rispetto al suo upstream.

- Le card degli strumenti non segnano più come fallite le chiamate concluse. Un comando il cui output
  contiene una riga `status:`, un `git diff --quiet` o `git grep` che segnala una
  differenza o nessuna corrispondenza, una ricerca code_graph che non trova alcun simbolo e la paginazione
  dei risultati tidy memorizzati ora risultano completati; un comando git che esce con codice diverso da zero
  risulta come uscita, come la shell; e un comando del browser o del computer interrotto
  perché l'utente ha preso il controllo risulta annullato.

- Meno chiamate di strumenti falliscono per un errore di argomento al primo tentativo: lo strumento git aggiunge un
  `git` iniziale mancante, read dichiara nel suo schema il limite di 10 destinazioni, e
  un Obiettivo pieno di attività completate spiega come fare spazio per le nuove. I log
  degli errori ora registrano le destinazioni di read e la dimensione completa dei batch di percorsi.

- Le richieste vengono tariffate al livello con cui sono state effettivamente inviate: le richieste Fast e
  Priority usano le tariffe pubblicate, una richiesta Fast ritentata come
  standard viene fatturata come standard, e le varianti Cursor Fast vengono fatturate come il
  modello del catalogo. Attivare Fast aggiorna subito la barra di stato.

- Le regole di convalida dei dati di Excel vengono controllate prima della creazione di una cartella di lavoro, così un
  tipo di regola sconosciuto o un limite mancante fallisce subito su entrambi i backend. Il
  riflesso dell'attività in tempo reale è una banda più corta e più pallida, e i nomi di riepilogo degli strumenti usano
  il peso medio.

## v0.9.175 - 2026-09-29

- Gli agenti Claude ora mantengono la cache della conversazione per 5 minuti invece di
  un'ora. Quando la richiesta successiva di un agente arriva dopo la scadenza di quella cache —
  dopo una lunga build o un test, o quando un agente concluso viene ripreso — esso
  compatta prima la propria conversazione, così la richiesta riscrive la conversazione compattata
  invece di tutto ciò che l'agente aveva accumulato. In una riproduzione dell'uso
  recente degli agenti Claude questo ha ridotto il costo in token degli agenti di circa un quarto. Le
  sessioni Lead restano invariate.

- Molte sessioni in esecuzione in parallelo non si rallentano più a vicenda. I messaggi
  in sospeso sono mantenuti per sessione, i riepiloghi delle sessioni e l'utilizzo del gateway vengono
  aggiunti invece che riscritti, le trascrizioni memorizzate vengono analizzate fuori dal ciclo
  principale, e un ciclo di memoria che fallisce rallenta i tentativi invece di ripetere in un ciclo serrato.
  Quando il daemon termina, registra il motivo. L'host di sessioni multiprocesso separato non
  esiste più; le sessioni vengono eseguite nel daemon stesso.

- L'utilizzo dell'abbonamento registrato prima di un cambio di account ora viene attribuito
  all'account in uso quando è iniziata la registrazione. Grok, Claude e Cursor
  riportano le versioni correnti del loro client invece di quelle fisse.

- L'app desktop non mostra più una sessione vuota quando il daemon consegna
  il contenuto subito dopo aver risposto alla richiesta di apertura. Lo script di avvio
  dell'app pacchettizzata è consentito dalla content security policy, e i controlli della radice del progetto,
  gli errori di dispatch del relay e il ripristino della sessione del browser sono stati corretti.

- Cartelle di lavoro e documenti modificati senza Office: svuotare una cella vuota non
  elimina più la cella successiva, l'eliminazione di un commento trova i commenti con
  formattazione dell'autore, le parti collegate con percorsi assoluti vengono risolte, e il testo che
  sembra un pattern di sostituzione viene inserito letteralmente.

- I runtime scaricati (PostgreSQL, pgvector, font, FFmpeg) vengono controllati
  rispetto a checksum fissati prima dell'uso. Gli strumenti nativi correggono un'analisi di
  window-id che poteva spezzare un carattere multibyte, un calcolo del tempo che poteva
  andare in overflow e una sostituzione di snapshot che poteva lasciare un file parziale.

## v0.9.174 - 2026-09-29

- La finestra di utilizzo ora risponde a una seconda domanda: come è stata
  consumata la quota di un abbonamento. Accanto all'utilizzo dei token, una scheda Utilizzo abbonamento segue le
  finestre di limite di ciascun provider — Codex, Claude, Grok, Cursor, Antigravity e
  OpenCode Go — mentre salgono e si azzerano, con i modelli che hanno mosso il contatore
  e la cronologia delle finestre precedenti. Mixdog registra ogni lettura della quota che
  misura; un aumento senza alcuna richiesta Mixdog alle spalle compare come uso esterno a
  Mixdog, ad esempio dall'app web del provider. Un contatore del provider nel riquadro
  a comparsa dell'utilizzo apre direttamente il suo abbonamento.

- `/doctor` funziona anche nell'app desktop, come finestra di dialogo (anche in Impostazioni →
  Sistema → Doctor). Esegue gli stessi controlli di integrità di sola lettura della TUI, tutti
  insieme con una scadenza per ciascun controllo, così un controllo bloccato non può nascondere gli
  altri, e ogni avviso o errore indica come risolvere.

- I nuovi set di diapositive PowerPoint vengono progettati in HTML. Il modello imposta ogni diapositiva in
  HTML e CSS, un Chrome o Edge locale la renderizza, e `author` trasforma ciò che il
  browser ha disegnato in oggetti PowerPoint nativi e modificabili: caselle di testo che mantengono
  le interruzioni di riga del browser, forme, linee, tabelle, grafici e immagini.
  Il testo coreano va a capo dove un lettore se lo aspetta, un controllo della geometria rifiuta le diapositive
  le cui allineamenti dichiarati il browser non può confermare, e `render` mostra
  ogni pagina HTML accanto al suo render PowerPoint. La via dello script resta per i
  set che vogliono i dispositivi misurati del kit, o quando non esiste un browser locale.

- Inserire o eliminare righe e colonne in una cartella di lavoro senza Excel ora
  riscrive tutto ciò che nomina quelle celle, come fa Excel: formule su
  ogni foglio, nomi definiti e aree di stampa, formati condizionali,
  convalide, serie dei grafici, origini delle pivot, filtri, collegamenti, unioni, tabelle e
  disegni. Prima le celle si spostavano mentre i loro riferimenti restavano fermi, quindi il
  totale di un report continuava a sommare il vecchio intervallo e riportava 72,200 dove Excel riportava
  74,700. Una modifica i cui riferimenti non possono essere riscritti viene rifiutata, con
  l'elenco, prima che cambi qualcosa.

- I PDF e le fasce di fogli di calcolo composte mantengono su una sola riga date, orari, frazioni e
  importi coreani. "10월 14일", "14시 30분", "3분의 1", "12만 6천 원" e
  "24억 원" non vengono più spezzati a metà, cosa che aveva diviso una data di decisione o
  un risparmio su due righe.

- I file Office risultano identici sia che li abbia prodotti Microsoft Office sia il
  writer portabile integrato. Un lungo confronto affiancato dei due ha
  allineato spaziatura, modalità di compatibilità e tabelle di Word; adattamento automatico, rientri,
  bordi, impostazioni di stampa e grafici predefiniti di Excel; a capo coreano, font dell'Asia
  orientale, piè di pagina, ritagli di copertina, ombre e trasparenza di PowerPoint; e allineamento
  e larghezze delle tabelle dei PDF. I controlli di revisione segnalano gli stessi problemi su entrambi i
  backend, i grafici di Excel possono leggere l'intervallo di un altro foglio, e `set_chart_data`
  mantiene i collegamenti e i nomi delle serie di un grafico.

- Computer Use funziona su macOS e Linux. Le build desktop per quei sistemi
  includono un backend nativo che parla il protocollo dell'host Windows e applica
  le stesse liste di azioni e gli stessi limiti. Una sequenza può ora anche agire su più
  elementi di una stessa osservazione: ogni passo successivo riverifica il proprio elemento rispetto
  all'albero di accessibilità attivo, e la catena si ferma a un cambio di finestra, a un
  errore, o a un elemento disabilitato o fuori schermo.

- L'app per telefono si apre e si riconnette più velocemente e sposta molti meno dati. La
  trascrizione compare subito dopo la prima sincronizzazione, le brevi riconnessioni riprendono
  come delta invece che con una risincronizzazione completa, il telefono rispecchia solo la scheda che mostra,
  la revisione compressa del turno legge nomi e conteggi dei file senza il testo della patch,
  e le ricerche lente nei progetti non bloccano più altre chiamate. Un'app per telefono tenuta
  aperta controlla se c'è un nuovo deploy quando torna in primo piano,
  e ne adotta uno fuori schermo anche a metà turno.

- Il daemon usa meno memoria e si blocca meno: le sessioni salvano solo ciò che
  è cambiato, il registro di utilizzo lavora fuori dal thread principale, i blocchi dei file e le chiamate
  git non lo bloccano più, e le trascrizioni lunghe vengono caricate a pagine da 1 MB. Desktop
  e telefono renderizzano il Markdown in streaming e lo scorrimento touch con meno layout,
  e la trascrizione dell'app web non sfarfalla più mentre le righe vengono misurate.

- L'input vocale mostra che si sta preparando finché l'acquisizione non inizia davvero, riscalda
  la trascrizione mentre parli e trascrive più velocemente senza bloccare
  l'app.

- I risultati degli strumenti costano meno token al modello. `read` restituisce le sue righe senza
  numeri di riga — la TUI e il desktop disegnano comunque la barra laterale — con circa il 16%
  di token in meno nelle sessioni registrate; gli avvisi di shell e task sono più brevi; e
  le modifiche riportano i percorsi relativi alla directory di lavoro.

- La compattazione porta con sé meno materiale obsoleto nelle finestre di contesto ampie. La
  conversazione letterale e la cronologia recente degli strumenti mantenute attraverso un Compatta sono
  limitate a 20,000 token invece di crescere con la finestra. Uno snapshot del browser
  o un'osservazione del desktop sostituiti da una successiva della stessa pagina o finestra
  mantiene solo il suo esito e un riferimento all'originale archiviato, e
  le risposte più vecchie scartano il replay opaco del provider mantenendo le loro chiamate
  e i loro risultati degli strumenti.

- Un provider brevemente non disponibile non termina più il turno nel momento in cui
  i suoi tentativi finiscono. Finché nulla è arrivato sullo schermo, il turno
  attende ancora alcuni cicli di recupero, da 15 secondi fino a un minuto,
  e segue il Retry-After del server. Quando uno stream si interrompe mentre gli argomenti di una chiamata
  di strumento stanno ancora arrivando, quella chiamata non viene eseguita, e al modello viene
  detto di dividere il contenuto in chiamate più piccole invece di rinviarlo
  per intero.

- OAuth di Cursor e Antigravity (Gemini) sono interruttori separati in Impostazioni →
  Sviluppatore, e ciascuno si attiva solo dopo che si conferma il rischio di
  restrizioni dell'account legato all'uso di quel provider tramite OAuth. La
  variabile d'ambiente `MIXDOG_DEV_PROVIDERS` non li attiva più.

- La conversazione non salta più quando le barre sopra il composer si aprono o
  si chiudono: scorrono sopra il movimento invece di spostare la trascrizione di
  tutta la loro altezza in una volta, e l'apertura di una sessione non fa più lampeggiare un conteggio di
  revisione del turno che scompare un attimo dopo.

- Rinominare un file o una cartella nell'explorer mantiene le sue schede dell'editor aperte
  sul nuovo percorso. Un file con modifiche non salvate viene rifiutato finché non viene salvato, poiché il suo
  buffer appartiene al vecchio percorso.

- Studio ripulisce in blocco: gli elementi selezionati, tutto ciò che precede una data,
  le voci i cui file non esistono più, o tutto di un tipo. Impostazioni → Informazioni elenca un
  indirizzo di supporto con i pulsanti Copia ed Email, e la finestra di dialogo del browser integrato
  Clear browsing data è stata rimossa.

- Un turno automatico di obiettivo che non chiama alcuno strumento ora attende invece di
  sollecitare di nuovo.

## v0.9.173 - 2026-09-22

- Un messaggio in coda ripristinato mantiene il testo confermato dal daemon. Ripristinarne uno
  pubblica due volte nello stesso istante — prima la stima locale, la risposta del daemon
  un attimo dopo — ed entrambe erano marcate con l'orologio. Quando
  arrivavano nello stesso millisecondo il prompt considerava la seconda come la prima e
  teneva la stima, così un messaggio modificato poteva tornare sottilmente errato. Il prompt
  ora segue il testo stesso, non solo il timbro.

- Saltare due volte nello stesso istante non perde più il secondo salto. Due richieste "vai a questa
  riga" nello stesso millisecondo avevano lo stesso timbro, e l'editor leggeva solo il timbro, quindi la seconda veniva scartata e il cursore restava
  sulla prima riga.

- Una ricerca che va in crash non porta più con sé l'intero motore di ricerca. Il
  motore sapeva già rispondere a una richiesta errata con un errore e continuare a
  servire, ma la build distribuita era compilata in modo che qualsiasi crash uccidesse il
  processo — perdendo ogni altra ricerca in corso e l'indice dei file
  caldo. Ora sopravvive, risponde a quella richiesta con un errore e mantiene
  le sue cache. Se un crash avviene mentre i file vengono raccolti,
  i percorsi raccolti vengono comunque pubblicati invece di scomparire silenziosamente dalla
  risposta.

- Applica ed Elimina nella riga di un provider locale stanno sulla stessa linea. Differivano
  di due pixel perché la riga mescolava un input più alto con un pulsante più basso.

- La pulizia del codice ti avvisa quando uno strumento non è quello che pensi. Se un
  formatter o linter con lo stesso nome è raggiungibile sulla tua macchina ma
  non è quello che esegue Mixdog, il report ora nomina entrambi, con le versioni —
  eseguire l'altro binario non dice nulla sul risultato che ti è stato mostrato. Una pulizia
  separa inoltre i riscontri nei file che hai già toccato dai riscontri nei
  file non toccati nel repository, così applicare le correzioni a un'intera
  directory non riscrive più file che non intendevi cambiare.

- L'aggiornamento dell'app installata non si interrompe più perché l'antivirus ha rimosso un
  file che l'aggiornamento scarta comunque. La preparazione decomprimeva l'intera app installata e
  eliminava la parte che stava per sostituire; un solo asset del renderer messo in quarantena
  bastava ad annullare il deploy.

## v0.9.172 - 2026-09-21

- Una pagina non si apre più annunciando download che non ha mai fatto. I file salvati
  appartengono alla sessione, ma ogni pagina teneva traccia di ciò che aveva segnalato partendo
  da zero, così ogni pagina aperta in seguito accoglieva il chiamante con tutto l'arretrato
  — una pagina di ricerca che segnalava un file salvato da un'altra scheda
  minuti prima. Una nuova pagina parte già a conoscenza di ciò che è accaduto prima della sua esistenza;
  un file salvato mentre è aperta continua a raggiungerla.

- I guasti del browser stesso non vengono più scambiati per quelli della pagina. Una chiamata CDP andata in timeout,
  un frame figlio che non è stato possibile agganciare, un'intercettazione a cui non si è potuto rispondere
  — tutti venivano registrati come errori della console della pagina, così una risposta su un
  sito sano poteva aprirsi con `CDP Runtime.evaluate timed out` come se il sito
  lo avesse registrato. Restano leggibili tramite `console`, contrassegnati con `[browser]`, e
  non contano più tra gli errori di cui una pagina è responsabile.

- Una scadenza raggiunta dietro una finestra di dialogo aperta lo dice. Un alert, confirm o prompt
  blocca il thread principale della pagina, quindi la chiamata successiva moriva per timeout con
  nient'altro che la scadenza — e il tentativo ovvio andava in timeout allo stesso modo. L'
  errore ora nomina la finestra di dialogo e il suo testo, e dice di rispondere con
  `handle_dialog` prima di agire di nuovo sulla pagina.

- Un cambio di route lato client riceve come risposta la schermata che ha prodotto, non quella
  che il chiamante ha lasciato. Le app a pagina singola cambiano l'indirizzo con `history.pushState`
  e renderizzano la nuova vista un attimo dopo; nessun documento viene caricato, quindi l'attesa vedeva una
  pagina quieta e restituiva subito — e un `expect.url` era soddisfatto dal nuovo
  indirizzo prima che fosse disegnato qualcosa. Fare clic su "Learn" su react.dev rispondeva con
  la home page sotto l'indirizzo `/learn`. Quando un'azione cambia l'indirizzo
  senza un caricamento, la risposta ora attende che la pagina si quieti e una condizione
  URL non può accorciare l'attesa. Misurato sul banco di prova su dispositivi reali:
  le latenze di navigate, click e snapshot sono invariate, perché solo i cambi di route
  nello stesso documento richiedono l'attesa aggiuntiva.

- Il dettaglio di un WebSocket mostra la richiesta di upgrade che ha effettivamente inviato. Venivano registrati solo l'
  indirizzo e la risposta dell'handshake, quindi `network` rispondeva con una sezione di
  intestazioni della richiesta vuota — e un upgrade rifiutato di solito si spiega
  con `Origin`, `Sec-WebSocket-Protocol` o un cookie. Le credenziali restano oscurate.

- Un clic che apre una scheda non viene più segnalato come un clic che non ha fatto nulla.
  Un link `target="_blank"` lascia intatto il documento corrente, quindi la risposta
  diceva "No observable change" e invitava il chiamante a cercare un elemento di copertura —
  mentre la pagina appena aperta stava in `list_tabs` senza essere menzionata.
  La risposta ora nomina la pagina aperta e come agire su di essa.

- `drag` accetta destinazioni senza snapshot come ogni altra azione del puntatore. Le sue due
  estremità accettavano solo ref o coordinate grezze, e gli elementi che una pagina rende
  trascinabili — card, righe di elenco, zone di rilascio — spesso non hanno un nome accessibile
  e quindi nessun ref, per cui spostarne uno significava prima ancorare uno snapshot visivo anche
  quando il selettore CSS era noto. `target` e `dropTarget` ora indicano le due
  estremità, risolte insieme in un'unica osservazione; ref e coordinate funzionano
  come prima, ed entrambe le estremità devono comunque essere indirizzate allo stesso modo.

- Un file salvato non viene più annunciato come richiesta fallita. Un indirizzo che
  si trasforma in un download annulla la propria navigazione, e Chromium segnala quell'
  annullamento come `net::ERR_ABORTED`, quindi una risposta che elencava il download
  lo elencava anche come recente errore di rete. Le richieste annullate — download, fetch
  abbandonati dalla pagina, navigazioni sostituite da un'altra — restano leggibili tramite
  `network` ma non vengono più segnalate spontaneamente come guasti della pagina; una richiesta che
  è davvero fallita lo è ancora.

- Una risposta `brief` non trasforma più un campo compilato in una modifica estesa a tutta la pagina.
  Confronta con l'osservazione precedente del chiamante, e quando quell'osservazione
  era limitata o filtrata non aveva mai riportato il resto della pagina — quindi ogni
  elemento al di fuori di essa veniva elencato come "changed or new". Compilare tre caselle di un
  modulo rispondeva con quindici elementi, e digitare una parola di ricerca rispondeva con
  centoquarantasei. La risposta ora tiene separato ciò che l'azione ha dimostrabilmente
  cambiato da ciò che l'osservazione precedente semplicemente non aveva coperto, e dice
  quanta parte della pagina conteneva quell'osservazione. Non viene omesso nulla in nessuno dei due casi.

- Le intestazioni di richiesta in `network` sono quelle effettivamente inviate. Chromium
  riporta prima un insieme provvisorio e aggiunge poi lingua, codifica, client hint e
  cookie, così il dettaglio di una richiesta poteva mostrare due intestazioni e far pensare che
  la pagina non avesse mai chiesto contenuti in coreano. Il secondo insieme viene unito;
  le credenziali sono ancora nominate e mai mostrate. I nomi delle intestazioni non distinguono le maiuscole
  e i due resoconti li scrivono in modo diverso, quindi l'unione mantiene una voce per
  intestazione — la grafia e il valore che sono andati sul filo — invece di elencare
  `User-Agent` e `user-agent` come se la richiesta li portasse entrambi.

- I siti vedono Browser Use come la build di Chrome che li renderizza. La stringa dell'agente
  riportava ancora la versione dell'app desktop e il runtime Electron, mentre i
  client hint ricevuti dalle stesse pagine nominavano solo Chromium; GitHub ha risposto
  a quella contraddizione con un muro di accesso su un repository pubblico. La
  partizione del browser ora presenta la semplice stringa Chrome — un'impronta in meno e
  meno deviazioni "browser non supportato" — e uno user agent emulato prevale ancora
  quando un'attività ne richiede uno.

- Le pagine che continuano ad agganciare frame possono essere di nuovo osservate. Portali e home page di notizie
  aprono slot pubblicitari e widget a raffica, e uno snapshot iniziato
  a metà raffica rinunciava con "frame topology changed during observation" —
  in modo riproducibile, al primo e al secondo tentativo. Le osservazioni non hanno effetti collaterali,
  quindi il collettore ora attende brevemente che la raffica si plachi e rilegge,
  fino a un piccolo limite, invece di consegnare al chiamante un errore per una pagina che era
  semplicemente occupata. Quando una lettura fallisce ancora, la risposta ora dice che la pagina è
  caricata e che è fallita solo la sua lettura, così il passo successivo è osservare
  di nuovo anziché abbandonare una pagina che sta bene.

- Una pagina riporta solo i propri errori. Le richieste e gli errori della console del
  documento precedente restavano nei registri, così uno snapshot di una pagina sana poteva
  elencare richieste interrotte del sito visitato prima, e `console` su una
  pagina pulita poteva rispondere con gli errori della pagina precedente — entrambi mandavano il
  lettore a caccia di un guasto che non c'era. Caricare un nuovo documento li cancella;
  navigare all'interno dello stesso documento li mantiene, perché nulla è stato ricaricato.

- Le race del display di Browser Use non sono più errori. Un'acquisizione che perde contro una
  navigazione o un ridimensionamento della finestra ora risponde con un marcatore di ricampionamento invece di
  un errore, perché il riquadro avrebbe comunque richiesto di nuovo qualunque cosa la
  pagina mostrasse dopo. La normale navigazione riempiva il log dell'app di errori
  di acquisizione — diciassette in un'esecuzione del banco di prova, ora nessuno — e un telefono associato
  segnalava la stessa race come "could not connect to browser screen"; ora
  ricampiona alla cadenza attiva e segnala solo un display che si ferma davvero
  senza fare progressi.

- Cancellazione dei dati di navigazione di Browser Use. Il riquadro del browser ha un pulsante gomma che
  rimuove la cache, i dati memorizzati dai siti su questo dispositivo e i cookie, ciascuno
  come decisione a sé: la cache è preselezionata perché perderla costa un solo ricaricamento
  più lento, mentre i cookie ti disconnettono da ogni sito e non sono mai il valore predefinito.
  Ogni ambito viene cancellato separatamente, quindi un errore viene segnalato come errore
  invece di sparire dietro gli ambiti riusciti. La cancellazione dei cookie riscrive anche
  il file sigillato che porta gli accessi di sessione attraverso i riavvii, così un
  accesso che hai cancellato non torna alla successiva apertura dell'app — e se
  quel file non può essere riscritto, i cookie vengono segnalati come non cancellati anziché
  come fatto. Finora la partizione condivisa cresceva su disco senza alcun modo di
  recuperare spazio.

- Le metriche `performance` di Browser Use riportano la memoria del processo che disegna
  la pagina, non solo l'heap JavaScript: una pagina le cui immagini e i cui livelli occupano
  la memoria prima sembrava piccola. La lettura nomina il processo, poiché un solo
  renderer può disegnare più pagine dello stesso sito.

- Il criterio di dominio di Browser Use copre le connessioni peer. Quando un operatore
  limita i domini che una pagina può raggiungere, WebRTC non aggira più il
  filtro tramite STUN e TURN: le connessioni peer vengono rifiutate nella pagina e
  in ogni frame figlio. Senza criterio di dominio non cambia nulla, e questo
  resta un contenimento per il codice della pagina e non un confine di rete.

- Screenshot di elementi in Browser Use. `snapshot mode=visual` accetta `ref` o
  `target` e restituisce quell'elemento come immagine a sé. Il riquadro viene misurato in
  pixel CSS del documento superiore — i frame dello stesso processo includono il proprio offset lato
  pagina, un frame cross-origin aggiunge il proprio offset di sessione senza l'hit
  test che protegge l'input, perché un'immagine non invia nulla e un frame
  sotto una trasformazione CSS ne merita comunque una — e il ritaglio è scalato in base al
  rapporto immagine-viewport, quindi vale
  anche su un display ingrandito o ad alta densità. Un elemento più alto o più largo della finestra
  viene ritagliato dall'acquisizione del documento anziché dal viewport, così una tabella
  o un articolo lungo arriva intero invece di terminare alla piega; solo una pagina troppo
  grande da acquisire ripiega sulla parte visibile, e lo dice. L'immagine è
  solo per ispezione: non viene mai vincolata come ancoraggio di coordinate, perché il ref
  resta il modo di agire sull'elemento. `mode=semantic`, `fullPage` e
  `format=pdf` rifiutano un target anziché ignorarlo.

- Fedeltà dell'input di Browser Use. `drag` ora completa il drag HTML5 proprio della pagina:
  l'intercettazione del drag di Chromium consegna il payload che la pagina ha avviato e
  il gesto termina come `dragEnter`/`dragOver`/`drop`, che è ciò che una card kanban, un
  elenco ordinabile o una zona di rilascio file ascoltano davvero;
  le pagine che tracciano solo eventi del mouse mantengono il percorso precedente. `type` invia un
  vero evento tasto per ogni carattere invece di inserire l'intera stringa, così
  l'autocompletamento guidato dai tasti e le combo box reagiscono, mentre i caratteri
  fuori dal layout US (coreano, emoji) vengono comunque inseriti come testo. `press`
  invia i codici tasto US per la punteggiatura (`.` era Canc, `-` era Ins),
  evita che una scorciatoia digiti un carattere, e non deduce più Maiusc da una
  lettera maiuscola, cosa che aveva trasformato `Control+A` in `Control+Shift+A`.
  `upload` rilascia file su un elemento che non apre mai un selettore di file, con una
  protezione che neutralizza un rilascio non gestito — altrimenti il browser porta
  la pagina al file rilasciato — e segnala chiaramente quando nulla lo ha accettato.

- Fedeltà dell'osservazione di Browser Use. `scroll text=` cerca nei frame e nelle shadow
  root come fanno `read` ed `expect`, sceglie una corrispondenza tra di essi, e non
  scorre più verso un elemento compresso. `expect.text` normalizza gli spazi
  all'interno di una riga ma mantiene le interruzioni di riga, così il markup indentato corrisponde mentre due
  blocchi separati non si fondono mai in una sola frase. La diagnostica della console mantiene
  ciò che una pagina ha registrato: gli argomenti oggetto arrivano come anteprima leggibile invece di
  un messaggio vuoto, le voci nominano lo script e la riga che un lettore
  aprirebbe, e un `throw` nudo non intercettato porta la sua posizione. Gli snapshot segnalano
  `aria-hidden`, una `select` nativa fallita elenca le opzioni che ha trovato, e
  `aria-labelledby` viene risolto all'interno di una shadow root.

- Browser Use conta la diagnostica che non è riuscito a includere. Il report di una pagina mostra i
  tre errori più recenti della console e di rete, che sembravano la storia completa:
  dodici errori arrivavano come tre. Il report ora indica il totale e
  rimanda a `console` o `network` ogni volta che l'elenco è limitato.

- Browser Use ammette quando un estratto di pagina si interrompe prima. Il testo visibile in uno
  snapshot è limitato, e il report diceva solo "condensed", così un articolo lungo
  sembrava un estratto che fosse l'intera pagina. Entrambi i percorsi di snapshot — l'acquisizione
  di accessibilità e il fallback DOM — ora segnalano un estratto troncato, e
  il report indica quanto ne contiene e dice che la pagina ha di più.

- Gli allegati riportano la dimensione dell'immagine che hanno effettivamente prodotto. Adattare un'
  immagine a un budget di patch per la visione rifila i bordi uno alla volta, il che può chiedere
  un riquadro che l'immagine non riempie; la versione risultante veniva quindi più piccola
  della dimensione riportata accanto, e le coordinate mappate attraverso quella dimensione
  erano sballate. Il ridimensionamento ora riporta le dimensioni dell'immagine prodotta.

- Browser Use dice dove è fallito uno script di pagina. `evaluate` manteneva solo la prima
  riga dell'errore del browser, quindi uno script di più righe riportava
  `TypeError: ...` senza nulla per localizzarlo. L'errore ora porta con sé il frame
  di stack più interno, e il banco di prova di integrazione fissa la posizione
  che riporta un throw su una riga successiva.

- Browser Use nomina un PDF invece di segnalare una pagina vuota. Aprire un link
  a un PDF registrava l'indirizzo, ma il guest non dispone di un visualizzatore dedicato, quindi lo
  snapshot mostrava una pagina senza titolo né testo e rumore di console su un foglio di stile del
  visualizzatore bloccato — nulla che dicesse cosa fosse successo. Il report della pagina
  ora dichiara che il documento è un PDF che questo browser non può visualizzare e che
  il file va letto dal suo URL, e gli errori che i componenti inclusi di Chromium sollevano per le loro risorse `chrome-extension://`
  non compaiono più come errori di console o di rete della pagina. Il banco di prova di integrazione
  copre la navigazione, il report silenzioso e un successivo snapshot della pagina.

- Browser Use smette di far rimbalzare `close_tab` sulla scheda visibile. `list_tabs`
  stampa la pagina visibile con un normale id di pagina, quindi puntarvi `close_tab`
  veniva risposto con `unknown background tab "p12"; call list_tabs` — l'elenco
  che aveva fornito l'id. Il rifiuto ora dice che la pagina appartiene al
  pannello del browser e suggerisce di navigarla altrove oppure `hide`, mentre
  nomi non correlati continuano a segnalare una scheda in background sconosciuta.

- Browser Use dice cosa ha davvero fatto una conferma di uscita. Una pagina che protegge
  lavoro non salvato fermava una navigazione con una finestra `beforeunload`, e la
  risposta chiedeva `handle_dialog` — ma Chromium risponde da sé a quella conferma,
  quindi la chiamata tornava sempre "no JavaScript dialog is currently
  open" mentre ripetere la navigazione ripeteva la stessa istruzione. La
  risposta ora dichiara che la navigazione è stata abbandonata e la pagina è rimasta,
  che non c'è più nulla a cui rispondere, e che il lavoro contenuto nella pagina
  va prima completato o scartato; il banco di prova di integrazione contiene l'intera
  sequenza, compresa la navigazione che passa una volta rimossa la protezione.

- L'emulazione della lingua in Browser Use raggiunge il server. `emulate locale` impostava
  solo `navigator.language`, così la pagina continuava a chiedere la vecchia lingua
  e i siti negoziavano contenuti che l'emulazione contraddiceva; ora porta
  la lingua anche come `Accept-Language`, e cancellarla ripristina la negoziazione propria
  del browser.

## v0.9.171 - 2026-09-18

- Recupero del rilascio: l'artefatto di staging del relay di produzione è identificato dalla sola
  esecuzione (`production-relay-<run_id>`) e viene caricato con `overwrite: true`. Il
  nome portava il tentativo di esecuzione, ma una riesecuzione parziale preserva il job riuscito
  `stage-production-web-relay` mentre riesegue
  `deploy-production-web-relay` come dipendente del job fallito, quindi l'artefatto
  legato al tentativo non esisteva mai e il deploy moriva con "Artifact not
  found" prima di poter raggiungere la produzione. È esattamente così che v0.9.170
  ha pubblicato la sua release GitHub e il pacchetto npm senza distribuire il relay
  web. `overwrite: true` evita che una riesecuzione completa, in cui il job di staging
  viene eseguito di nuovo, entri in collisione con l'artefatto del tentativo precedente, e
  il gate di rilascio verifica sia il nome sia l'overwrite.

## v0.9.170 - 2026-09-17

- Consolidamento del prompt di sistema. Ogni regola ora ha un solo proprietario: il livello
  condiviso (`rules/shared/*.md`) è solo policy degli strumenti e si apre con
  `# Tool Calls` (prima il batching; `05-parallel-calls.md`), il ruolo Lead è
  un solo file (`rules/lead/LEAD.md`: comunicazione con l'utente, briefing degli agenti e
  notifiche di completamento dietro `<!-- tools: agent -->`, tono), e il
  contratto comune degli agenti è un solo file (`rules/agent/AGENT.md`: catena di
  comando, nessuna auto-verifica, inglese, forma della consegna). `00-general.md`,
  `02-persona.md`, `lead-brief.md`, `00-core.md`, `00-common.md` e
  `75-goal.md` non esistono più — le loro frasi sopravvissute sono passate al file che
  le possiede, e le frasi che la descrizione di uno strumento già enuncia (`load_tool`,
  `Skill`, `goal`, approvazione di `memory`, `task wait`, outline di `code_graph`,
  forma della chiamata read, instradamento Git, instradamento browser/computer) sono enunciate lì
  soltanto. La precedenza è per ruolo: l'ultima richiesta esplicita dell'utente per Lead,
  l'ultimo brief di Lead per gli agenti. La regola del preambolo di Lead ora porta
  il suo motivo (l'utente vede solo il tuo testo) e chiede una riga, non un conteggio
  di parole; la regola del briefing dice che un agente non vede mai la conversazione, che
  i risultati vengono sintetizzati in percorsi, righe e nell'esatta modifica ("based
  on your findings" mai), e che il risultato di un agente non viene mai previsto.
  Le regole sulle azioni distruttive che erano distribuite su quattro sezioni stanno in una sola
  sezione `# Destructive Actions`. I file di ruolo (`agents/*/AGENT.md`) eliminano le
  frasi su blocco/consegna che il contratto possiede; `maintainer` ottiene frontmatter con nome e
  descrizione. Stili di output: l'intestazione `## Depth` sostituisce
  `## Depth Variation`, e la formulazione dei report di avanzamento vive solo nelle regole di Lead.
  Il workflow Default non porta più il paragrafo del revisore di fallback;
  viaggia con il blocco della modalità di orchestrazione che le modalità di delega
  iniettano. Descrizioni degli strumenti: `edit` non rimanda più a `apply_patch`
  sulle superfici che lo hanno filtrato, `shell` dice che Git va a `git` solo quando
  quello strumento è presente, `read`/`grep` eliminano i limiti di byte che il runtime riporta
  comunque, `code_graph` dichiara che `symbols` è l'outline. I provider che
  consegnano da soli il promemoria del round (`anthropic-oauth` come messaggio di
  sistema limitato al turno, `cursor` tramite il suo relay) dichiarano `deliversRoundReminder`
  così il canale del runtime resta silenzioso — le sessioni Cursor non ricevono più il
  promemoria del batching due volte per round. Il controllo di provenienza del suggerimento di batching
  normalizza i separatori di percorso e accetta una directory mostrata come prefisso di un
  percorso più profondo nel risultato precedente, così una chiamata successiva su un percorso che l'ultimo
  risultato aveva rivelato non viene più letta come una chiamata singola non correlata (due
  falsi positivi per sessione prima). Lo schema di route di `setup` dichiara
  `contextPercent` come intero limitato (l'esecutore richiede ancora un
  multiplo di 10) così Gemini smette di ricevere un segnaposto di enum non
  rappresentabile. Le aspettative dei test obsolete rimaste dal commit sul batching
  sono state aggiornate, e due test dipendenti da tempi/ambiente sono resi
  deterministici. La skill di progetto `gamerscroll-article` è limitata al
  suo progetto.
- Le release GitHub ora portano come note la sezione CHANGELOG.md della versione,
  seguita dal link di confronto; la bozza prima si affidava alle note
  generate da GitHub, che elencano solo le PR unite e lasciavano la pagina
  con un semplice link `Full Changelog` perché Deploy committa direttamente su main.
- Batching degli strumenti: dopo tre round di chiamata singola dello stesso strumento di fila le cui
  chiamate non dipendevano l'una dall'altra (nessun argomento preso dal risultato precedente,
  nessun passo ordinato dopo una mutazione; uno strumento diverso riavvia la serie, così
  read → shell → apply_patch non viene mai segnalato; le attese di task, Computer Use,
  i passi del browser e i caricamenti di schema/skill non contano mai), oppure un
  round di chiamate dello stesso strumento che differiscono solo per un campo array, il runtime aggiunge un
  breve `<system-reminder>` che nomina gli argomenti array sulla superficie di strumenti
  della sessione; si ripete ogni volta che il pattern si ripresenta e solo un round
  in batch lo cancella (tracciato come `batching_nudge`). Un `read` di un singolo file subito dopo
  un round grep/code_graph/glob/find che ha localizzato più file riceve
  l'insieme localizzato nella forma che accetta una chiamata `read`
  (`[{file_path, offset, limit}, …]`; una read per file nella stessa risposta
  sui provider il cui schema read accetta solo stringhe di percorso), tracciato come
  `located_sites`: una sessione registrata di Gemini 3.8 Flash localizzava i file con
  grep 13 volte e li leggeva comunque una finestra alla volta (63 letture, 20 su
  28 file letti due volte o più). Le descrizioni di `read` e `grep` ora dicono
  cos'è il batch — ogni file e intervallo che toccherai, prima di modificare,
  in una sola chiamata — e il piè di pagina della lettura a finestre chiede una sola lettura più ampia
  invece della finestra successiva. Le regole condivise ora enunciano l'ordine di lavoro sui file
  una volta sola (`# Tool Calls`: enumera solo quando l'ambito è ignoto → localizza
  ogni sito → una fase di lettura di finestre `{file_path, offset, limit}`, ≤10 per
  chiamata → ogni modifica in una risposta → una verifica) ed eliminano le
  frasi che prima ne dicevano parti in tre posti; le descrizioni di `read`,
  `grep`, `edit`, `apply_patch` e `code_graph` si riducono a quel
  contratto (code_graph da ~150 a ~90 parole), e il marcatore smart-cap di una lettura a finestre
  nomina la forma delle finestre localizzate; un ulteriore passaggio riduce
  la prosa dei parametri che ripeteva le regole o dettagli interni (`Skill`,
  `find`, `cwd`, `git`, `code_graph.mode`, `grep.path`/`text`,
  `include_noise`, il cheat PowerShell di shell e `timeout_ms`) — la superficie
  di strumenti di Lead scende da 13.4 KB a 12.7 KB. Esecuzioni GPT-5.6 su otto task prima
  e dopo restano a 8/8 con lo stesso ambito di round, tempo e costo; l'
  unica regressione trovata lungo la strada (un round di backup per input di sola lettura e
  rassegne `git log` dopo che due clausole di protezione erano state tagliate) è ripristinata. La
  regola di backup ora dice dove va la copia — nella stessa risposta della prima
  ispezione, mai in un round a sé — perché "inside the first inspection
  call" faceva aprire a GPT-5.6 2.8 round di solo backup per esecuzione di otto task quando la
  prima ispezione era una chiamata `read` o `git`; con la formulazione corretta non
  ne ha aperto nessuno e ha messo in batch ogni backup con quell'ispezione. Il
  promemoria seriale non tratta più un array dentro una singola chiamata come un batch: una
  revisione registrata di Gemini 3.8 Flash eseguiva quindici round di una sola chiamata, alternando
  chiamate `git` di uno e due comandi, e non lo meritava mai perché ogni round
  con array azzerava la serie. Il controllo di provenienza ora ricorda anche sei round
  invece di due, così un elenco di file da `git diff --name-only` percorso un elemento
  per round non fa più passare ogni elemento come qualcosa che il diff precedente
  aveva rivelato. Altri due promemoria del runtime:
  `late_locating` (una ricerca dopo una lettura che non ne ha preso nulla) e
  `located_sites` che consegna una finestra per sito localizzato —
  comprese le righe `(Lstart-end)` di code_graph — suddiviso in più chiamate read
  oltre dieci. I file di policy delle route
  (`rules/routes/*.md`) ora dichiarano anche un `turn-reminder:` di una riga (letto
  una volta nel blocco `<system-reminder>` finale del turno utente, prima della
  prima risposta del turno) e un `round-reminder:` di una riga accanto alle loro
  regole statiche; il ciclo dell'agente risolve quest'ultimo per provider/modello e
  raggiunge il modello dopo ogni round di strumenti — come messaggio di sistema limitato al turno di Anthropic
  (`clear_at: next_user_message`) su `anthropic-oauth`, il
  pattern che Anthropic documenta per Claude Fable 5.1, oppure come
  `<system-reminder>` del runtime dopo i round di chiamata singola altrove (`per_round`). Il
  promemoria per Fable 5.1 passa da una costante di provider codificata ai
  file di route; le cronologie registrate con la frase precedente la riproducono
  byte per byte. Un solo file, `routes/common.md`, porta i promemoria di batching
  per ogni route (un file senza restrizioni è la base; un file che nomina
  `models:` o `providers:` aggiunge a quella riga per le sue route anziché
  sostituirla) —
  Gemini procede con una chiamata per round una volta arrivati i risultati degli strumenti, Grok
  mette in batch le chiamate ma non ha mai usato argomenti array: i suoi schemi di strumenti appiattiti
  tenevano solo il ramo scalare di ogni campo uno-o-molti
  (`read.file_path`, `grep.pattern`, `git.command`, …). L'appiattimento per Grok
  ora mantiene il ramo array di tali campi (un valore viaggia come array
  di un elemento) e lo dice nella descrizione del campo, così il
  contratto di batching vale anche su quel provider. Le regole condivise ottengono una
  sezione `# Parallel Tool Calls` che enuncia chiaramente il contratto (le sessioni registrate di
  Gemini 3.8 Flash emettevano una chiamata per round in 105/105 round;
  con la sezione in vigore un'esecuzione headless ha messo in batch quattro file e git in
  una risposta). Le regole legate a provider/modello vengono caricate da `rules/routes/*.md`
  tramite il frontmatter `providers:` / `models:` e vengono rese dopo le regole
  condivise in BP1.
  `MIXDOG_ANTIGRAVITY_DUMP_DIR=<dir>` scrive ogni corpo di richiesta Antigravity
  (contenuti, strumenti, config; mai intestazioni o token) per l'ispezione del wire,
  la controparte Gemini di `MIXDOG_OAI_WS_DUMP_DIR`; `mixdog exec` passa inoltre
  `MIXDOG_XAI_CACHE_TRACE` e `MIXDOG_XAI_RESPONSES_CACHE_SCOPE`
  per le sonde della cache xAI.
- Le richieste xAI Responses non inviano più per impostazione predefinita un `prompt_cache_key` per sessione
  (`MIXDOG_XAI_RESPONSES_CACHE_SCOPE` ora ha come valore predefinito `none`, il corpo letterale di Grok
  Build): la chiave di sessione divideva la cache del servizio in corsie
  e misurava due round freddi per esecuzione contro uno, e nessun riutilizzo del
  prefisso tra sessioni. `session` e `prefix` restano selezionabili.
  `MIXDOG_ANTIGRAVITY_FC_MODE=AUTO|ANY|VALIDATED` sostituisce la modalità di
  function calling di Antigravity per le esecuzioni A/B, e
  `benchmarks/terminal-bench-2.1/analysis/tool-batching-by-model.mjs` riporta
  le percentuali di chiamate multiple e di argomenti array per modello da `agent-trace.jsonl`.
- `mixdog exec` associa l'account OAuth selezionato nel pool provider-accounts
  dell'host (la credenziale che l'accesso scrive oggi), ripiegando sul
  singolo file di credenziali legacy; prima era accettato solo il file legacy o un
  `*_CREDENTIALS_PATH` esplicito, quindi gli host con solo pool fallivano con
  "credentials are unavailable". `mixdog exec` inoltre non resta più 2–4 minuti
  dopo la sua risposta prima di emettere `result`: la rimozione della radice pristine
  veniva ritentata su Windows per l'intero budget rmSync (50 tentativi lineari ≈ 128s, due volte quando
  il percorso del postmaster la rieseguiva) mentre l'handle SQLite del registro di utilizzo e il `pg.log` di un
  daemon di memoria in chiusura erano ancora aperti. Il registro viene chiuso
  prima della rimozione ed exec passa un budget di 10 tentativi (≈5.5s)
  (`cleanup({ rootRemovalRetries })`); una radice residua viene lasciata alla
  scansione periodica degli orfani anziché al chiamante.

## v0.9.169 - 2026-09-16

- Code Tidy: Install ora scarica i motori principali (Biome, ruff, shfmt,
  shellcheck, PSScriptAnalyzer) con avanzamento, e la scheda integrata elenca
  ogni motore con la sua versione, linguaggio, origine e dimensione; i motori raccolti
  in seguito da un progetto compaiono nello stesso elenco. I motori mancanti al momento del tidy
  vengono scaricati automaticamente per impostazione predefinita (`tidy.downloads` rispetta ancora `ask` e
  `never`). PSScriptAnalyzer è un download gestito verificato con sha256 dalla
  PowerShell Gallery anziché un modulo solo host, e C# ottiene un vero runner
  dotnet-format. Correzioni: le intestazioni diff di rustfmt 1.9 e i percorsi `\\?\` vengono
  analizzati, i report Biome di grandi dimensioni non collassano più a zero riscontri quando
  l'output è suddiviso in blocchi, la correggibilità viene classificata tramite `biome explain`, e
  la regola dei commenti di cronologia rimuove solo i commenti interamente di cronologia
  e non si estende mai oltre il commento (poteva eliminare l'istruzione successiva).
- Le righe della barra laterale condividono un unico tag di stato accanto al titolo per integrati,
  plugin, skill, server MCP, pianificazioni, webhook e agenti: nulla quando
  abilitato, altrimenti `Not used`, `Not installed`, `Installing… N%`, `Failed`
  o `Not connected`. Gli agenti disabilitati mantengono la loro riga del modello.
- FastDirect rifiuta di riconfezionare o installare un `app.asar` la cui chiusura delle
  dipendenze di produzione è incompleta e ripiega su una build completa, così un
  updater rotto (`Cannot find module 'graceful-fs'`) non viene più ereditato
  da ogni aggiornamento incrementale.
- I worker degli agenti che sono stati eliminati non vengono più resuscitati dalle scansioni delle sessioni
  o dall'elenco agenti del desktop; le sessioni concluse registrate di nuovo mantengono il
  loro vero orario di fine, così i lease scadono invece di ripartire ogni ora.
- Le modalità di orchestrazione `none`, `focused`, `balanced` e `swarm` sostituiscono il
  workflow Solo e si scelgono per sessione; le impostazioni sono localizzate.
- Desktop: i link a percorsi locali nel markdown si aprono nell'editor, e l'editor
  apre file al di fuori del progetto.
- Browser Use serializza gli snapshot per pagina e rafforza i percorsi di attesa e
  acquisizione.
- Computer Use: un renderer di overlay congelato viene ritirato e sostituito, lo stato
  di recupero dell'input sopravvive al cambio, e le fixture dell'overlay non terminano più
  in anticipo su una macchina con un solo display.
- Shell: gli host PowerShell non bloccano più in modo rigido `grep`, `sed` e `awk` nel
  preflight; la descrizione dello strumento instrada invece il lavoro verso gli strumenti dedicati. Regole,
  skill, README e il nuovo `docs/context-efficiency.md` sono aggiornati.
- Il repository è formattato con Biome 2.5.13 (`biome.json` fissa lo
  stile esistente), rustfmt, dotnet-format e PSScriptAnalyzer; import inutilizzati,
  helper morti ed export usati solo nel file sono rimossi.

## v0.9.168 - 2026-09-16

- La chiusura di una sessione Computer Use invia sempre la propria richiesta di rilascio. Il
  rilascio speculativo del timer di inattività veniva ereditato quando era ancora
  in corso, così un rilascio anticipato rifiutato poteva lasciare i claim del worker e della
  finestra della sessione in chiusura bloccati fino al riavvio dell'app.

- Overlay di Computer Use: due controlli, Stop e Riprendi. Il pulsante di pausa
  non c'è più (toccare il desktop cede già il controllo all'utente); la pillola ora
  mostra perché un controllo non è disponibile o perché una richiesta è fallita invece di
  reagire in silenzio. Stop ripristina un errore di pulizia bloccato una volta che ogni worker
  di input è terminato, così l'host non richiede più un riavvio dell'app, e
  la conferma di uscita del worker attende fino a 5 secondi invece di 1.
- Computer Use cattura una finestra dalla propria superficie renderizzata anziché
  copiare il desktop, con un budget di cattura limitato; un rilascio di risorse non
  confermato ritira quel worker. Tastiera e digitazione in background vengono controllate
  prima che venga inviato qualsiasi input, così un percorso non supportato non fa nulla. Un nuovo
  comando attende finché il rilascio della sessione precedente non è confermato. Stop attende anche
  l'annullamento del turno dell'agente, indipendentemente dalla pulizia dell'input nativo.
- Le attese di Browser Use rispettano l'annullamento e rifiutano di mescolare un URL con il testo di un
  documento successivo; un ripristino fallito dopo lo screenshot a pagina intera è terminale. I selettori
  CSS mantengono gli spazi interni, rifiutano insiemi di corrispondenze troppo grandi e
  indirizzano ogni corrispondenza in modo univoco. I download concorrenti condividono un unico totale
  di byte di sessione; le richieste di approvazione descrivono azioni e indirizzi, mai i valori dei moduli.
- Code Tidy è un integrato installabile, come Office: Impostazioni → Integrati
  lo installa e lo attiva, e la skill `code-tidy` guida lo strumento `tidy`.
  Scan rileva i linguaggi di un progetto e risolve ogni formatter o linter
  dalla configurazione del progetto, poi dai binari locali al progetto, da PATH, o da un download
  gestito verificato con sha256 (ask, auto o never). Esegue Biome, ruff, clang-format,
  shfmt, shellcheck, StyLua, gofumpt, dprint, Air e Mago, oltre a
  rustfmt, gofmt e PSScriptAnalyzer della toolchain, e applica pacchetti strutturali
  (rimozione dei commenti di cronologia, `debugger`, catch vuoti, marcatori TODO) su 31
  linguaggi. `fix` è un dry-run a meno che non sia impostato apply, e le scritture passano per la
  stessa pipeline delle altre modifiche. Le licenze dei motori sono incluse con lo strumento.
- I chiamanti e i chiamati di `code_graph` provengono da siti di chiamata analizzati, non dalla ricerca
  testuale; anche i riferimenti a forma di chiamata usano quei siti. Un binario del grafo più vecchio
  che non può emetterli fallisce con un rimedio di ricostruzione invece di una risposta vuota.
  Le righe dell'outline usano un unico vocabolario di tipi, segnano gli export, mostrano le
  firme e annidano i membri sotto il loro genitore. `find_symbol` preferisce un file di
  implementazione a un `.d.ts` di accompagnamento e segnala quando la
  dichiarazione si trova al di fuori dei file richiesti. I token degli identificatori provengono dal
  parse tree, quindi un nome che compare solo in un commento non conta più
  come riferimento. Solidity, Haskell e HCL entrano nell'insieme di estrazione con
  archi di import (24 linguaggi di estrazione, 31 analizzati). I dati dei siti di chiamata vivono in
  una cache sidecar così la cache principale del grafo mantiene la stessa dimensione.
- Il binario nativo del grafo incorpora tree-sitter 0.27 e ast-grep 0.45.3, aggiunge le
  modalità `--scan`, `--langs` e `--outline`, ed estrae simboli, import
  e token di identificatori dalle regole YAML.
- L'outline di fallback del grafo dell'editor desktop analizza le nuove righe di simboli in
  un outline annidato con icone dei tipi.
- Le domande sulla struttura (export, firme, membri, chiamanti, importatori) vanno
  a `code_graph` prima di `read` o `grep`; la formulazione sul parallelismo del flusso
  di lavoro degli strumenti è una sola regola.
- La manutenzione della memoria non promuove più i riepiloghi delle conversazioni a
  istruzioni permanenti: non esiste un terzo ciclo. Il ciclo 2 rivede la cronologia delle ricerche per
  duplicati e discendenza senza riscrivere i riepiloghi. La memoria permanente resta
  curata dall'utente tramite `memory`; `recall` cerca per impostazione predefinita in tutta la cronologia,
  comprese le righe archiviate in precedenza.
- L'utilizzo di Antigravity Gemini mostra le finestre condivise di 5 ore e settimanali dal
  riepilogo della quota dell'account, non dai contatori del catalogo per modello, e le richieste usano
  il canale giornaliero senza failover automatico dell'host.
- Il riquadro Agenti espande solo le righe che apri, mostra un conteggio dei discendenti su
  lead, e dice "Waiting for agents" finché i discendenti stanno ancora
  lavorando invece di trattare il genitore come inattivo o completato.
- Il composer offre una piccola tavolozza di comandi slash per i comandi frequenti
  (`/new`, `/model`, `/compact`, `/context`, `/goal`, `/inherit`, `/fast`);
  il registro completo continua a funzionare quando digitato direttamente.
- Le menzioni di file nella conversazione restano testo semplice finché il percorso non è confermato
  nel Progetto proprietario; cartelle e documenti si aprono ancora nel sistema operativo, e le
  aperture nell'editor passano un token di accesso.
- L'elenco di utilizzo nella barra laterale allinea etichette dei provider, contatori, percentuali e
  orari di azzeramento su un'unica griglia; il catalogo dei modelli mantiene sette recenti.
- Una nuova sessione attende che i salvataggi delle impostazioni in sospeso finiscano, e gli strumenti MCP
  usciti dal catalogo corrente non vengono chiamati a metà turno.

## v0.9.167 - 2026-09-15

- L'avvio della sessione riporta quali strumenti shell comuni sono presenti ("Shell tools
  at startup"), misurati nella shell di login su POSIX e nel PATH del processo
  su Windows, così un modello non indovina più `python` contro `python3` né chiama
  `file` dove è assente; una risposta sconosciuta non rende nulla.
- `read` rende una sola volta le finestre sovrapposte di un file, non riporta più
  gli intervalli di modifica non letti come già consegnati, e non eredita mai un
  contrassegno obsoleto di corpo-intero-consegnato dopo che un file cambia; le letture array rispettano la
  loro opzione no-stub e la descrizione indica i reali limiti di output.
- `git` esegue i comandi concatenati con `&&` come array ordinato (fino a 10) invece di
  rifiutarli, e riconosce i repository bare.
- La cache di lettura della sessione rispetta l'allowlist degli strumenti, rileva le modifiche di solo `ctime`,
  non memorizza mai un corpo catturato prima di una modifica a metà lettura, tiene separati
  i suggerimenti di offset pubblici e legacy, e copre le letture array pubbliche.
- Gli array di `web_search` mantengono segnalati come errori i fallimenti parziali e totali.
- Le regole e le descrizioni degli strumenti integrati sono più brevi con lo stesso comportamento: la
  descrizione di `shell` porta la mappa comando→strumento e vieta i nomi degli strumenti come
  comandi shell; la guida su `timeout_ms` copre i controlli usa e getta; la guida a Lead
  che vale solo con lo strumento `agent` è omessa dai workflow senza delega;
  le regole chiedono ogni azione indipendente che le prove attuali
  richiedono in una sola risposta, di applicare patch direttamente da prove decisive, un
  campione prima della logica di parsing e porzioni limitate per dati grandi o binari.
- Il runtime desktop è sincronizzato con il lavoro corrente sull'harness di browser e computer,
  e i test di contratto degli strumenti sono rafforzati di conseguenza.

## v0.9.166 - 2026-09-14

- Studio riconosce l'account ChatGPT selezionato dopo l'accesso al provider e i
  cambi di account, usando lo stesso percorso di credenziali della chat senza ripiegare
  sulle credenziali di un altro account.

## v0.9.165 - 2026-09-14

- Il dock di Source Control mantiene la sua finestra di righe legata all'elenco attivo: un
  dock ricostruito (cambio di scheda, dalla superficie di primo avvio all'elenco) non scorre più verso
  righe vuote.
- Gli asset di rilascio macOS vengono caricati tramite lo script elimina-poi-riprova su entrambe le
  architetture, così un'esecuzione di recupero non fallisce più su un asset già
  esistente nella bozza nascosta.
- Gate di rilascio: ogni corsia passa in verde sui runner ospitati. Linux installa
  NanumGothic per i PDF in Hangul e l'attuale LibreOffice per le revisioni
  renderizzate; il controllo del cursore su Windows fissa la sua preferenza di movimento;
  le aspettative dei test seguono i contratti distribuiti.

## v0.9.164 - 2026-09-14

- Compattate le regole condivise e di Lead e le descrizioni degli strumenti integrati con lo
  stesso comportamento in meno token; la descrizione di `shell` mantiene solo il suo ruolo,
  il confine con gli strumenti dedicati a file/ricerca/Git e il contratto dei task
  in background.
- Le esecuzioni headless (`mixdog exec`) dichiarano che nessun utente interviene a metà esecuzione: la
  richiesta è trattata come approvata e portata a termine prima di riferire,
  invece di fermarsi a porre una domanda a cui nessuno può rispondere.
- `apply_patch` digitato nella shell non viene più reindirizzato al motore
  delle patch; il modello chiama `apply_patch`/`edit` direttamente.
- Un Obiettivo fermato si ritira come uno completato: il prompt successivo dell'utente
  lo archivia, e confermare un arresto lo archivia subito.
- Le statistiche di utilizzo attribuiscono token e costo misurati per richiesta nel registro,
  e l'explorer di utilizzo del desktop mostra la ripartizione risultante.
- Correzioni al wire del provider Cursor.

## v0.9.163 - 2026-09-10

- Rifinita la localizzazione dell'interfaccia, la selezione della lingua all'avvio, i menu nativi e
  la formattazione tradotta; mantenuto aggiornato il bootstrap della lingua web tra gli aggiornamenti.
- Rafforzati la proprietà dell'input di Computer Use e i controlli di sola osservazione, confermati
  i target di testo Electron prima di digitare, e migliorata la gestione di cursore e sessioni.
- Migliorate la ricerca nativa dei file e le letture a intervalli, ed evitato che calcoli in corso
  invalidati o annullati ripopolino la cache dei risultati.
- Inclusi benchmark di ricerca, copertura di regressione, audit di localizzazione e
  deliverable di progetto e documenti generati.

## v0.9.162 - 2026-09-09

- La finestra Imposta un obiettivo si apre centrata nel riquadro il cui composer l'ha sollevata,
  oscurando solo quel riquadro; i riquadri vicini restano visibili e utilizzabili e la barra del
  titolo non viene più oscurata. Fuori da un riquadro ripiega sul livello della finestra.
- Un riquadro in primo piano non copre più la maniglia di divisione sul proprio bordo: un riquadro
  del browser (o qualsiasi riquadro in primo piano) può di nuovo essere ridimensionato dal bordo sinistro/superiore.
- Web fetch riporta una fase che scade alla scadenza totale come
  `FETCH_TIMEOUT` invece di `STAGE_TIMEOUT`.
- Computer Use usa per impostazione predefinita la consegna in background per l'input semantico supportato;
  `foreground_unavailable` ora chiede all'utente di attivare la finestra di destinazione
  invece di descrivere un errore di blocco del primo piano.
- L'esecuzione di rilascio v0.9.162 si è fermata al gate dei test e non ha distribuito nulla; le sue
  note qui sotto sono consegnate da questo rilascio.

- Mixdog è ora distribuito con licenza Apache-2.0 invece di MIT. I componenti di terze parti
  mantengono le loro licenze esistenti e le note di attribuzione.

- Browser Use e Computer Use chiedono una volta per sessione prima della loro prima chiamata
  live. La prima chiamata `browser`/`browser_devtools` o `computer` che un modello effettua
  in una sessione passa per la richiesta di approvazione dello strumento con l'azione che vuole
  compiere; consentirla copre il resto della sessione, rifiutarla restituisce il
  motivo al modello con l'istruzione di non riprovare, e un riavvio chiede
  di nuovo. Le sessioni senza interfaccia di approvazione (headless, di proprietà di un agente) non sono soggette a questo controllo.
  `setup set_first_use_approval name:browser|computer enabled:false` lo disattiva
  per singola capacità, e `MIXDOG_BRIDGE_FIRST_USE_APPROVAL` lo sostituisce per
  processo.

- Browser Use accorpa due gesti in quelli vicini. Una casella di controllo o un
  pulsante di opzione si imposta con `fill` con `checked` invece di `text` — per un solo controllo,
  un elemento di `fields` o un passo di `sequence` — così l'azione separata `check` non
  esiste più; e `forward` non esiste più, poiché lo snapshot precedente mostrava già
  l'URL a cui fare `navigate` mentre `back` resta un gesto. `locate` ed `extract`
  restano: il primo è una ricerca visiva (a pixel) senza equivalente semantico, il
  secondo legge righe attraverso frame e shadow root aperte che `evaluate`
  non può raggiungere.

- `capture` di Computer Use elimina le opzioni `quality`, `maxWidth` e `max_ocr_words`:
  si applicano i valori predefiniti ottimizzati dell'host (qualità JPEG, larghezza di riduzione e un
  limite di parole OCR che il budget degli elementi già limita), e il dettaglio illeggibile è
  uno `zoom` anziché una ricodifica. I filtri degli elementi (`query`, `role`,
  `visible_only`, `include_noninteractive`, `continuation`) e la geometria di movimento di
  `window` ora dicono cosa fanno invece di viaggiare nello schema senza spiegazioni.

- Browser Use e Computer Use dichiarano il loro gradino della scala degli strumenti dove il
  modello decide. La descrizione di `browser` si apre con "last resort: prefer
  web_fetch, an MCP tool, or a CLI in shell", `computer` con "last resort
  after an MCP tool, shell/CLI, and Browser Use; never a stand-in for a page
  action browser refused", e le regole condivise e entrambe le skill portano la stessa
  scala, così un servizio che ha un'API o una CLI viene raggiunto tramite essa invece che tramite
  uno schermo. Nessuna descrizione è cresciuta: la scala ha sostituito formulazioni che le skill
  possedevano già.

- Browser Use è composto da due strumenti. `browser` mantiene il lavoro quotidiano sulle pagine — navigate,
  snapshot, read, click, fill, moduli, finestre di dialogo, schede, download, letture di console e
  rete — mentre i controlli per sviluppatori `emulate`, `cookies`,
  `storage`, `intercept`, `init_script` e `performance` passano allo strumento
  differito `browser_devtools`, che pilota le stesse pagine e lo stesso accesso e
  carica il suo schema alla prima chiamata. Lo schema quotidiano elimina i 33
  campi usati solo da quelle azioni (attributi dei cookie, geolocalizzazione, limitazione della CPU,
  corpi di intercettazione, opzioni di trace), le note dei campi di ciascuno strumento nominano
  solo le sue azioni, e una chiamata che raggiunge lo strumento sbagliato viene rifiutata
  indicando lo strumento da chiamare. L'host, il suo registro delle azioni, il criterio di approvazione e
  il banco di prova di integrazione mantengono l'unico contratto di azioni condiviso.

- Gli schemi degli strumenti integrati dichiarano solo contratti. Le descrizioni e le note dei campi degli strumenti `office`, `computer`,
  `media` e `setup` eliminano le frasi di metodo e
  criterio che le loro skill già possiedono — batching, quando fare snapshot o
  `describe`, correggere un audit nello stesso turno, riuso di `design.content`, gestione
  delle macro, do-not-rearrange, contenuto dello schermo che non autorizza mai un'azione,
  polling dei video, la procedura di approvazione delle eliminazioni — il che rimuove circa 2.2 KB
  (office −878 B, computer −492 B, media −432 B, setup −424 B) dalla superficie
  degli strumenti inviata a ogni turno. Le skill pptx, xlsx e pdf ora portano le
  regole che vivevano solo nello schema (un batch di operazioni note,
  `describe` solo per un campo sconosciuto, contenuto del documento non attendibile), e la
  skill computer-use enuncia il contratto di chiamata una volta sola invece di ripetere ogni
  frase dello schema.

- Browser Use richiede meno chiamate per attività. `click`, `fill`, `type`, `select`,
  `hover`, `upload` e `scroll` — e ogni elemento di `fill.fields` e ogni passo di
  `sequence` — accettano un `target` senza snapshot (`{role, name}`, `{name}`,
  o `{selector}`) invece di un `ref`: l'host osserva da sé la pagina,
  agisce solo su una corrispondenza esatta (più corrispondenze di sottostringa si risolvono in quella
  letterale unica), e un target ambiguo fallisce con i candidati e
  i loro ref aggiornati. `query` su `snapshot`, `read` e `wait` abbina
  parole chiave separate da spazi con OR (le corrispondenze con tutte le parole chiave vengono prima)
  e accetta espressioni regolari `/pattern/i`, e un filtro che non trova nulla dice
  quanti elementi o caratteri stava filtrando. I controlli trasparenti o con
  pointer-events:none non vengono più rifiutati di netto: una casella nascosta
  selezionata con un clic tramite la sua etichetta, e la protezione del target di input accetta
  l'attivazione dell'etichetta. `fill` su un editor `contenteditable` sostituisce il
  contenuto come input digitato dopo una selezione totale anziché sovrascrivere il suo DOM.
  Le risposte annotano "No observable change" quando un gesto ha lasciato intatti documento, URL
  e valori dei controlli, `brief:true` elenca solo gli elementi nuovi
  o cambiati dall'osservazione precedente, gli errori della console vengono riportati una volta
  quando nuovi, e una postcondizione che già valeva è un avviso anziché un
  errore. Gli snapshot contrassegnano gli input di file con `file-input`, `accept=…` e
  `multiple`; gli screenshot a pagina intera ancorano nel flusso gli elementi fissi e sticky
  per l'acquisizione; e i cookie di sessione sono memorizzati cifrati con il
  portachiavi del sistema operativo e ripristinati all'avvio, così gli accessi sopravvivono a un riavvio dell'app.

- Il chrome sopra l'input del prompt — capsula Obiettivo, avanzamento del runtime, approvazione
  degli strumenti, barra del contesto della bozza e slot di revisione del turno — ora vive in un solo
  `ComposerDock`, e la trascrizione non ondeggia più quando quel chrome si risolve:
  lo slot di revisione resta riservato mentre la prima lettura autorevole del worker per un ambito
  è in corso, così un diff che arriva dopo che la trascrizione è mostrata riempie la
  geometria esistente invece di ridimensionare di nuovo il viewport. Lo spazio liberato non
  viene mai trattenuto da un timer. L'host desktop smette inoltre di rileggere un'intera
  sessione dopo ogni prompt accettato (il recupero "missing baseline" del
  log del daemon): un frame di risposta o di corsia che ripete la revisione che la
  proiezione già detiene è stato applicato, non una baseline incrociata. I
  flip di montaggio/smontaggio della capsula Obiettivo sono attribuibili con `MIXDOG_DESKTOP_PERF=1`.

- Una capsula Obiettivo non compare più e scompare da sola. Due percorsi di pubblicazione
  producevano il lampeggio: il pulse della route ogni 2 s leggeva il record grezzo dell'Obiettivo mentre
  l'archivio dell'input utente di un Obiettivo completato era ancora in scrittura, così la
  capsula ritirata tornava per un frame; e su Windows una lettura dell'Obiettivo
  che cadeva dentro la sostituzione atomica del file (`EPERM`/`EACCES`/`EBUSY`, o la
  scrittura in corso del runtime stesso) emergeva come "nessun Obiettivo" per quel frame. Le
  pubblicazioni della route ora leggono l'Obiettivo attraverso la maschera dell'archivio di continuazione dell'obiettivo,
  e l'archiviazione degli Obiettivi risponde a tali letture dall'ultimo record confermato.

- Browser Use non si ferma più per l'approvazione: la finestra desktop "Consenti una volta"
  che proteggeva `upload` e `clear` condiviso di cookie/localStorage non esiste più, il
  campo `confirm` esce dal contratto dello strumento browser, e la skill browser-use
  elimina le sue regole di via libera in conversazione. `MIXDOG_BROWSER_CONFIRM_ACTIONS`
  e `MIXDOG_BROWSER_DENY_ACTIONS` restano l'unico modo per confermare o rifiutare
  azioni nominate.

- La colonna di lettura del riquadro — composer, trascrizione e dock di Studio — non
  attende più che un riquadro di 1536px si allarghi: da 768px mantiene 800px finché
  il riquadro non supera 1000px, poi segue l'80% del riquadro fino al
  tetto di 1000px a 1250px, così le finestre 1536/1680 e 1920 con un pannello laterale aperto
  smettono di fermarsi a 800px, e un divisore che attraversa il gradino non fa più scattare
  la colonna di 200px.

- Il pannello Sessioni si apre con due righe di avvio fisse, `New task` e
  `New Studio`, fissate sopra l'elenco delle sessioni. Studio quindi lascia la
  barra delle attività: la sua voce di barra solo-avvio e le eccezioni di avvio nel
  layout della vista laterale, nel dock del riquadro e negli interruttori del dock sono ritirate, e un layout
  di barra memorizzato elimina l'id `studio` al caricamento.

- La destinazione Workflow della barra delle attività confluisce nel pannello Progetti: una
  barra degli strumenti `Project | Workflow` — l'interruttore di sezione del pannello Estensioni, ora
  condiviso come un unico componente `SidebarSectionToolbar` — alterna l'elenco
  dei progetti e i pacchetti di workflow, gli agenti predefiniti e le definizioni degli agenti; il
  `+` dell'intestazione segue la scheda Project; `/workflow` e `/websearch` aprono la
  scheda Workflow; e un layout di barra memorizzato elimina al caricamento la vista `workflows` ritirata.

- Il kit della skill pptx guadagna un vocabolario di design nello stile dei sistemi di design
  basati su token: `palette()` ricava tre intensità di linea (`lineSubtle`,
  `line`, `lineStrong`) e quattro colori di stato (`T.state.positive | warning |
  critical | informative`, ciascuno come `solid` / `weak` / `text`, con contrasto
  garantito e mantenuti sotto la banda satura del revisore così una colonna di verdetto
  non fa mai scattare `accent_hue_overuse`); ogni distanza poggia su un'unica scala di spaziatura
  (`SPACE`) nominata per relazione (`GAP.bind` / `within` / `between`, `GUTTER`,
  `PAD`, `M`); ogni ruolo di testo porta un'interlinea fissa; i portatori ripetuti
  (badge, callout, serie di chevron, stat, tabella) leggono la loro anatomia da `SPEC`
  con varianti `tone`, un gradino di scala `stat` e un helper `statBand()`; le icone
  corrispondono a quattro fasce di dimensione; e un nuovo `references/writing.md` fissa le regole di
  frase, registro, numero, data, denaro, unità e margine di traduzione, collegato
  dalle skill docx e xlsx. Ogni portatore di spec firma la propria forma, e la
  ricevuta di composizione rilegge le firme (`slides[].specs`,
  `deck.specs`: conteggio, diapositive, varianti, anatomie) così un portatore la cui dimensione
  del testo o il cui carattere si è discostato tra le diapositive appare come una seconda anatomia.

- I token di design di Office ricavano gli stessi quattro colori di stato (`positive`,
  `warning`, `critical`, `informative`, ciascuno con un campo `Weak` e un gradino
  `Text`, controllati nel contrasto rispetto alla tela, al pannello chiaro e al campo);
  i gate decisionali docx e xlsx disegnano Release e Stop sugli stati positivo e
  critico invece di una tinta letterale e del secondo accento, e il `calloutTone` di una
  sezione `compose_document` mette il suo callout su uno stato.
  L'area di stampa di un dashboard `compose_sheet` ora segue il pannello decisionale,
  così un gate Stop in una colonna oltre la tela non viene più tagliato dalla
  pagina renderizzata ed esportata.

## v0.9.161 - 2026-09-06

- Gli audit di Office misurano Arial, Helvetica, Times New Roman, Courier New,
  Calibri, Cambria e Georgia nei loro caratteri aperti compatibili per metriche
  (Liberation, Arimo/Tinos/Cousine, Carlito, Caladea, Gelasio) ovunque
  l'originale non sia installato, invece di segnalare il carattere come non disponibile
  e approssimare l'adattamento — una macchina Linux con i caratteri Liberation ora
  controlla una presentazione come fa Windows. Il pacchetto radice guadagna le corsie `test:slow` e
  `test:live`, e le corsie runtime della CI installano i caratteri Liberation.

- I commit del Controllo del codice sorgente accettano un riepilogo digitato a mano più una descrizione
  opzionale: preset dei messaggi di commit, controlli di formato, autocompletamento e generazione
  con IA lasciano la scheda Git & GitHub e il modulo di commit, e le preferenze legacy
  `desktop.git` non vengono né lette né scritte.

- Computer Use elimina l'editor di autorizzazione lato impostazioni (blocco di finestra e
  azione, scadenza): resta senza restrizioni per impostazione predefinita con le protezioni
  permanenti — protezioni dell'input, gestione dell'elevazione, presa di controllo dell'utente, protezioni
  dell'ambiente — e un file di autorizzazione salvato non può più scadere in un
  blocco totale. La restrizione in-process sopravvive per un host incorporante tramite
  `MIXDOG_COMPUTER_POLICY_FILE` e `host.updateAuthorization`, nulla viene
  salvato, e l'esportazione della diagnostica degli errori resta. Lo strumento guadagna
  `wait_for_user`: quando l'utente prende il controllo, il modello attende per un intervallo
  limitato e poi cattura lo stato aggiornato invece di indovinare
  i permessi.

- Ogni scheda di Estensioni e Integrati apre la stessa finestra di dettaglio — intestazione con
  identità e titolo, sezioni con la stessa spaziatura, un piè di pagina con una gerarchia di azioni, con quella
  distruttiva a sinistra, un unico stile di pulsante di azione — e le finestre di aggiunta/modifica di Progetti
  la raggiungono. La scheda Git & GitHub porta l'account GitHub
  (accesso gh tramite codice dispositivo); la scheda Local Provider
  elenca i modelli installati con dimensione, contesto e stato di esecuzione, una sezione Caricamento
  modelli per la rimozione dei modelli dalla memoria durante l'inattività, e fatti in tempo reale (build del runtime, GPU,
  memoria libera, server), mentre riparazione e verifica restano guidate dalla chat
  tramite la skill local-provider. I fatti di stato/piattaforma lasciano le finestre
  perché il controllo dell'intestazione e il badge dell'elenco li dicono già. I
  fogli di stile delle estensioni sono divisi in `extension-list.css`,
  `extension-dialog.css`, `extension-editors.css` e `rail-controls.css`.

- Obiettivo: riprendere un Obiettivo in pausa e avviare il suo task approvato sono una sola scrittura
  durevole — `resume` accetta aggiornamenti e aggiunte di task, contrassegnare un task
  `in_progress` riprende l'Obiettivo, e la sola contabilità non concede mai
  l'approvazione. Lo stato di un Obiettivo in pausa raggiunge il modello quando la richiesta
  viene preparata, dopo l'idratazione, invece di un promemoria una tantum sulla risposta dell'utente,
  così nessun turno può perdere il fatto che un Obiettivo è in attesa.

- I telefoni sincronizzano le loro viste alla riconnessione: dopo l'handshake sicuro il
  browser chiede al desktop una baseline coerente delle sue sessioni aperte
  (snapshot, elenco sessioni, pool di agenti, stati delle sessioni) e le pubblicazioni
  live vengono trattenute finché non arriva, così un telefono riconnesso non dipinge più una
  trascrizione obsoleta né perde la coda di un turno. La trascrizione consegnata ai telefoni
  omette il materiale di replay del provider sia nei delta sia nelle baseline.

- La creazione di nuovi task sopravvive a una connessione remota interrotta: ogni richiesta
  porta una ricevuta durevole, così un nuovo tentativo dopo un timeout o una riconnessione approda
  sulla stessa sessione riservata invece di crearne un duplicato, e il watcher dello
  store dei progetti si riprende da solo e riconcilia il catalogo mentre è
  inattivo.

- Conversazioni e barre delle schede si rivelano senza scatti: una trascrizione visitata
  si mostra quando le sue righe visibili e l'offset finale concordano tra i frame (entro
  un secondo, così lo streaming o un font lento non la nascondono mai), e una barra delle schede
  decide l'overflow dal layout di destinazione anziché da una scheda a metà crescita.

- Le azioni del catalogo Local Provider (`searchLocalProviderModels`,
  `inspectHuggingFaceModel`, `registerHuggingFaceModel`) esistono sulla superficie di sessione
  su cui le risolve il daemon, così una chiamata setup instradata attraverso il
  desktop non fallisce più come azione di sessione non disponibile.

- I cataloghi delle lingue dell'interfaccia desktop sono di nuovo allineati con il renderer: le stringhe
  che le viste del controllo del codice sorgente e i comandi slash leggono tramite `t()` mancavano
  da ogni catalogo (la scheda mostrava "History" in coreano), le frasi coreane del
  pacchetto di traduzione legacy ritirato sono migrate in `ko.json` così
  le etichette dinamiche ("Ln 42", "Callers of …") si traducono di nuovo, e le
  stringhe dei menu e delle finestre native sono generate dagli stessi cataloghi. Il coreano è
  completo; le altre dieci lingue ripiegano sull'inglese per le frasi più recenti
  finché non vengono tradotte.

- La build dell'importatore del browser sostituisce un checkout upstream scritto a metà sotto
  TEMP invece di generare un errore. Harness di test: le suite del renderer possono importare
  moduli che includono un foglio di stile di funzionalità (un import `.css` si risolve in un
  modulo vuoto sotto Node), il controllo di import del daemon dell'artefatto compilato viene eseguito nella
  corsia live dopo una build, e le fixture dei percorsi dello store delle impostazioni si risolvono nella
  grammatica dei percorsi dell'host stesso.

- La skill e il runtime pdf adottano la disciplina inspect-first delle
  skill PDF di riferimento. Lettura: uno snapshot riporta `encrypted` e
  `passwordRequired` invece dell'errore proprio di pdf-lib, `open`/`snapshot` con
  `password` leggono il testo di un file bloccato per quella chiamata senza conservare la
  password, ogni modifica su un file cifrato rimanda a `secure` → decrypt,
  le pagine portano dimensione e rotazione, i segnalibri tornano sotto `outline`
  con la pagina che ciascuno apre, e l'estrazione del testo (snapshot office, allegati
  della chat, strumento read) mantiene le fini di riga come a capo così paragrafi e
  righe di tabella sopravvivono. Moduli: i campi espongono il tipo
  `text|checkbox|radio|dropdown|optionlist`, `options`, `readOnly` e
  `multiline` di cui un fill ha bisogno; `fill_form` nomina un campo o un'opzione sconosciuti
  insieme a ciò che esiste e riporta `filled`; `add_form_field` e
  `create` accettano `optionlist`, `required`, `readOnly`, `maxLength` e
  `fontSize`; il lint segnala una casella troppo piccola per essere usata (`formIssues` su create,
  `field_too_small` in `issues`); `preview_fields` scrive una copia con ogni
  campo e qualsiasi casella proposta delineati e nominati così un render mostra il posizionamento
  prima di un fill; un menu a discesa o un elenco con opzioni coreane non
  fallisce più alla creazione perché il widget è dipinto con il carattere
  incorporato fin dall'inizio; e un campo multilinea ha come predefinito 11 pt invece della
  dimensione automatica di pdf-lib, che disegnava la prima riga enorme e scartava il resto.
  Caratteri: `create`, `add_text`, `watermark`, `fill_form` e OCR incorporano
  da soli un carattere Unicode installato quando il testo è coreano, CJK,
  cirillico o greco (`pdf-fonts.mjs`; `fontPath` sceglie ancora; `detect`
  nomina il carattere come `portable.pdfUnicodeFont`). Scrittura: `create` manda a capo
  la prosa senza spazi per carattere, rispetta `\n`, manda a capo le celle di tabella e fa crescere le
  righe, ripete l'intestazione dopo un'interruzione di pagina, numera l'output multipagina,
  e accetta `columnWidths`, `level` dei titoli, `align` delle immagini, `orientation`,
  `footer` e più formati di pagina. Modifica: `merge_pdf` accetta `sources:[path | { path,
  pages, title }]`, `index` e `bookmarks:true`; `add_bookmark` scrive una
  voce di outline; `extract_pages` scrive in `output` e `split_pages` un file
  numerato per pagina o ogni `every` pagine senza toccare il documento
  di sessione; `extract_attachment` fa il round-trip dei file incorporati; `rotate_pages`
  si somma alla rotazione corrente; `delete_pages` mantiene una pagina; `compress`
  riporta `bytesBefore`/`bytesAfter`; `add_text` accetta `align:'center'|'right'`
  e numera un file esistente tramite `{page}`/`{pages}`; `highlight` segna
  ogni corrispondenza di `find` (o una casella; `wholeWord`, `regex` e `first` la
  restringono) con un segno a fusione multiply che lascia il testo leggibile; `add_link`
  posa un link invisibile su una corrispondenza che apre un URL o un'altra pagina, oppure
  con `urls:true` fa sì che ogni indirizzo http(s) nel testo si apra da sé;
  `stamp_image` si adatta entro i margini a meno che non sia dimensionato;
  `issues` non riporta più due volte una pagina scansionata e nomina il contenuto attivo
  (`active_content`: JavaScript, Launch, azioni all'apertura, link a file o
  ad altri schemi non web) senza seguirlo. Analisi: `pdf-layout` con
  `query` restituisce solo le corrispondenze con le loro caselle; le sue caselle di testo seguono
  il tratto sulle pagine ruotate e per il testo diagonale, ed esso e lo snapshot riportano
  `origin` quando una casella di pagina non parte da 0,0. I segni di `find` invertono la
  trasformazione di visualizzazione per gestire sia gli offset di origine sia le rotazioni di pagina
  di 90/180/270 gradi senza riorientare il documento; `first:true` preserva l'ordine
  delle righe del documento a ogni rotazione. Il layout elenca i
  link di ogni pagina (`url` o la `page` di destinazione) e aggiunge le linee (`lines`) di ogni pagina e
  `boxes` (piccoli quadrati contrassegnati `checkbox`), che è ciò di cui ha bisogno la compilazione di un modulo
  senza campi; `pdf-tables` legge una tabella con bordi dai suoi
  rettangoli di cella (`source:'ruled'`, celle a capo intatte) prima dell'ipotesi
  di allineamento del testo (`source:'alignment'`) e scrive un CSV per tabella
  quando viene dato `output:<dir>`, come `pdf-images` scrive file PNG e riporta
  dove si trova ogni immagine nella pagina; OCR adatta
  ogni parola invisibile alla sua casella così il livello di testo mantiene spazi singoli. Le anteprime
  di pagina (`render`, `qa`, `finalize`) danno a pdf.js i suoi caratteri
  standard inclusi, così una pagina impostata in Helvetica o Times non viene più resa
  con spaziatura tra le lettere. L'adattatore è diviso in `pdf-writer`, `pdf-forms`,
  `pdf-draw` e `pdf-fonts`, e la skill è riscritta come inspect →
  create → edit → secure → verify con il requisito qpdf (PATH o
  `MIXDOG_QPDF_PATH`), l'avvertenza sui bit di permesso e il limite del testo in-place
  dichiarati.

- La skill e il runtime xlsx adottano la disciplina di modellazione che un lettore si aspetta
  da un foglio di calcolo: un audit delle formule indipendente dal backend (condiviso da `issues` portabile
  e dalla revisione di qualità) segnala un riferimento di foglio multi-parola senza virgolette, un collegamento
  a cartella di lavoro esterna, una percentuale memorizzata come numero intero,
  un anno con separatore delle migliaia e una cifra memorizzata come testo
  per ogni cartella di lavoro (più, come informazione, un foglio lungo la cui intestazione
  non è bloccata e una colonna di tabella di numeri in formato Generale), e
  con `auditProfile:'financial-model'` un tasso inline in una formula, una divisione
  non protetta, una formula isolata che rompe lo schema della sua riga o colonna,
  un singolo riferimento oltre l'estensione popolata del foglio (l'errore di uno
  che si ricalcola senza problemi), un valore fisso dentro una riga di formule, e input
  indistinguibili dalle
  formule, più un input letto da una formula che non porta alcuna nota sulla fonte e una
  quadratura del foglio Checks che risulta FALSE — su entrambi i backend, poiché `issues` di Excel
  ora integra l'audit condiviso nei riscontri propri dell'host. Gli snapshot
  espongono formato numerico, carattere, colore e riempimento di ogni cella con stile (gli interi BGR di Excel
  si normalizzano nella stessa forma RRGGBB), le note legacy per cella e per
  foglio, le tabelle Excel per foglio (i record al loro interno sono dati che la tabella
  alimenta, così l'audit chiede una nota solo sulle ipotesi esterne ad essa),
  intervalli uniti e riquadri bloccati nella forma di Excel,
  i booleani come booleani, il `defaultStyle` della cartella di lavoro, e un riepilogo
  `document.conventions` (carattere predefinito, caratteri in uso, formati numerici
  per colonna, marcatori degli input, input di esempio) così una modifica può adeguarsi alle
  convenzioni del file stesso; `set_formula` mette tra virgolette i nomi di foglio multi-parola che la
  cartella di lavoro contiene (e, su entrambi i backend, qualsiasi nome multi-parola scritto
  prima di `!` e di un riferimento) e riporta la `normalizedFormula`, il ricalcolo di
  LibreOffice restituisce uno `status` con `totalErrors`, un `errorSummary` per
  tipo di errore e cella, e le `unparsedFormulas` che LibreOffice ha riscritto in
  minuscolo, e `finalize` rifiuta una cartella di lavoro il cui ricalcolo ha trovato un qualsiasi
  errore anche quando la revisione è stata saltata. La skill riscrive le sue regole attorno a zero
  errori nelle formule, formule al posto di risultati incollati, specifiche letterali, ipotesi
  documentate, la legenda di compilazione e l'adeguamento alle convenzioni di un file esistente,
  con `references/model-conventions.md` per colori, formati numerici,
  struttura, il foglio Checks e le fonti.

- La skill pptx si apre con una tabella di instradamento — un nuovo set di diapositive è uno script
  `author`, un set esistente è `open` → `snapshot` → `batch`, e la lettura è
  uno `snapshot` paginato o l'estrattore di sorgenti — e risolve i percorsi dei suoi script
  tramite `${MIXDOG_SKILL_DIR}`, così il QC delle pagine, il revisore indipendente e
  `source-extract.mjs` (spostato nella skill con un test) funzionano da qualsiasi
  Progetto. La sezione di modifica nomina le insidie che il runtime ha davvero:
  una diapositiva duplicata condivide la sua parte grafico con la sorgente, la
  decorazione del template resta dove l'ha messa il numero di righe del segnaposto, e uno script
  che dichiara il proprio `pres` eredita la tela 10 × 5.625 in di pptxgenjs.
  Le skill docx, xlsx e pdf aggiungono i trigger che gli utenti scrivono davvero
  ("Word", "Excel", "PDF 읽어", "PDF 만들어"), e la skill docx dice come uno
  snapshot mostra un'interruzione di riga.

- La modifica portabile di PowerPoint risolve il target della relazione di un grafico come fa
  il pacchetto: pptxgenjs lo scrive come nome di parte assoluto
  (`/ppt/charts/chart1.xml`), che `set_chart_data` e le altre operazioni sui grafici
  di una presentazione creata riportavano come parte mancante.
  Gli snapshot portabili ora mantengono le interruzioni di riga e le fini di paragrafo come a capo — il testo di forme
  e note di una presentazione, e il testo di paragrafi, celle, commenti,
  revisioni, note e controlli di contenuto di un documento Word — invece di unire "4주차" e
  "잔존율".

- Le barre delle schede dei riquadri animano aggiunte e chiusure con la temporizzazione delle animazioni dell'interfaccia: una nuova scheda cresce
  dal nulla mentre le vicine si restringono, così la serie non va mai in overflow
  della barra e poi torna indietro, e una scheda chiusa collassa sul posto mentre le
  superstiti scivolano nel suo spazio invece di saltare. Una bozza promossa a
  sessione si scambia ancora istantaneamente, e la barra elimina il suo stato inutilizzato di
  mantenimento della larghezza.

- La creazione in Office guadagna tre strutture per la qualità dell'output: `author` e
  `batch` restituiscono un `audit` misurato (adattamento, limiti, contrasto, spaziatura, pacchetto)
  con conteggi per diapositiva e un mandato di correzione nello stesso turno che conta i suoi round;
  `author` rifiuta di consegnare una presentazione le cui cifre non hanno alcun fatto alle spalle
  (`facts_gate`) a meno che il brief non dichiari `facts: sample`, che porta
  un'informativa sulle cifre illustrative attraverso qa e finalize; e la skill pptx
  include `scripts/qc-pages.mjs`, un correttore per pagina che esegue una sessione nuova
  per diapositiva con il solo strumento office e adotta la sua copia di lavoro solo quando
  i difetti misurati della pagina non sono cresciuti e nessun'altra diapositiva è cambiata.

- Le skill dividono la riga dell'elenco in una descrizione di una frase e un
  trigger `when_to_use`; l'elenco delle skill del modello mostra `description — trigger`
  tagliato a 250 caratteri, l'editor delle skill guadagna un campo Trigger separato, il
  validatore di skill-creator avvisa quando una riga dell'elenco verrà tagliata, e ogni
  skill integrata è riscritta nella nuova forma.

- L'isola Obiettivo della sessione allinea il suo elenco di task con l'intestazione compressa,
  separa le righe con linee sottili, e si comprime al clic esterno o con Esc.

- La superficie per telefono segue il chrome del desktop: l'indicatore del contesto sta accanto
  al selettore del modello del composer, i segni della barra degli strumenti condividono la famiglia lucide,
  e il foglio destro si apre come un'unica unità dock la cui intestazione porta gli stessi
  interruttori di vista della barra del desktop.

- Le skill integrate vengono distribuite da una sorgente di skill inclusa, e le guide Office
  diventano le skill pptx, docx, xlsx e pdf condizionate dalla funzionalità che guidano.
  Le impostazioni raggruppano skill, server MCP e hook dipendenti sotto il loro plugin
  o la loro funzionalità integrata.

- Office crea presentazioni PPTX da script pptxgenjs con una guida al design,
  kit di helper, menu dei layout e QA visivo guidato dal modello, e tollera
  le differenze nell'ordine dei figli di presentazione e grafico.

- Le chiamate degli strumenti forzano gli argomenti in testo JSON alla forma di schema dichiarata,
  compresi gli schemi interni del registro.

- Browser Use divide URL, schede, partizione, oscuramento dei dati e criteri degli script di snapshot
  in moduli dedicati; Computer Use rifinisce il modello dell'overlay, il backend
  di input e il coordinamento delle sessioni.

- Il warmup di avvio del desktop, il ripristino del dock laterale, i tempi di azzeramento dell'utilizzo, i file di
  discovery di proprietà del bridge e il recupero del trasporto delle sessioni mantengono reattivi gli avvii a freddo e
  le riconnessioni. I deploy FastDirect precaricano il runtime installato.

- Il test runner separa i livelli fast, slow e live con report dei tempi;
  gli store delle sessioni mettono in cache i riepiloghi delle trascrizioni e le scansioni degli elenchi;
  le utilità di richiesta dei provider rafforzano la gestione del wire di Anthropic, Cursor e OpenCode.

## v0.9.160 - 2026-09-02

- La TUI ora installa il suo runtime Ink patchato da un asset di rilascio versionato.
  Le build di produzione, gli harness dei frame e le sonde di carico risolvono il pacchetto
  installato preservando il comportamento personalizzato di cursore, selezione e rendering.

- L'avvio del desktop ora rivela shell di riquadri utilizzabili prima che l'idratazione più lenta di catalogo e
  runtime sia completata. Le superfici Browser, Terminale, Editor e dock laterale
  si ripristinano in modo indipendente, con sonde di prontezza mirate e servizi host
  differiti che mantengono reattivi gli avvii a freddo.

- Browser Use e Computer Use ora hanno moduli host basati sui ruoli anziché
  monoliti piatti. Le azioni del browser condividono instradamento esplicito, ciclo di vita del guest e
  contratti di risposta con una gestione più solida di selettori di file e finestre di dialogo, mentre
  Computer Use separa le responsabilità di discovery, osservazione, input, sessione, overlay e
  backend con una copertura di sicurezza ampliata.

- I moduli runtime di Office sono organizzati per ruoli core, design, qualità, portabile,
  PDF, COM e benchmark. Composizione libera, selezione del layout guidata da riferimenti,
  scene PowerPoint create e controlli di garanzia renderizzati migliorano la
  qualità visiva senza indebolire l'output modificabile né i confini delle transazioni.

- Le sessioni Anthropic OAuth ora apprendono una versione minima della CLI richiesta dal provider,
  persistono solo aggiornamenti sicuri verso l'alto e ritentano una volta la richiesta rifiutata senza
  sovrascrivere la configurazione esplicita della versione.

## v0.9.159 - 2026-09-01

- L'accettazione del rilascio su Windows ora controlla l'inventario canonico di 16 voci delle
  impostazioni invece del vecchio conteggio precedente alla navigazione.

- Computer Use ora coordina i lease del target in primo piano, ricattura dopo le
  transizioni di finestra, convalida sequenze di azioni limitate ed espone un overlay di
  presa di controllo dell'utente. I percorsi di cattura, tastiera, targeting e recupero sono
  divisi in moduli mirati con una copertura più ampia di host e bridge.

- Browser Use guadagna registri con ambito di sessione e superfici persistenti per conversazione.
  Le viste browser, diff e utilità possono restare collegate al dock laterale di ciascuna
  conversazione, mentre le letture di file locali sostituiscono il ritirato percorso duplicato
  dell'explorer delle cartelle.

- La compattazione a contesto nuovo ora porta un passaggio di consegne limitato della Memoria, preserva
  la continuazione del turno attivo e lo stato dell'envelope degli strumenti, e mantiene stabili i layout
  della cache del provider attraverso la compattazione. L'ingestione della Memoria proietta la trascrizione
  compattata in modo coerente invece di affidarsi al ritirato percorso fast-track.

- La generazione di presentazioni Office aggiunge direzione creativa, grammatica dei layout, flusso
  visivo semantico, revisione estetica renderizzata e un punteggio di qualità di rilascio così
  l'output delle presentazioni è più vario e coglie prima le composizioni deboli.

- Il tumulto di verifica e infrastruttura di rilascio cala nettamente: il monolite
  tool-smoke di 3,500 righe è ora quattordici suite `node --test` mirate sotto
  `scripts/tool-contracts/` con asserzioni fragili sulla formulazione esatta allentate a
  contratti di frasi chiave, la selezione dei percorsi della CI ha un'unica fonte in
  `scripts/release-paths.mjs` sia per il gate di rilascio sia per la pianificazione del deploy,
  e un rilascio salta la riesecuzione della corsia critica quando il gate ha già
  verificato esattamente gli stessi commit.

- Nessuna suite può più marcire in silenzio: i restanti monoliti di test
  (provider-toolcall, session-transport, shell-hardening) sono suite per dominio
  sotto `scripts/`, il gate di rilascio ora esegue i contratti degli strumenti
  e di compattazione (recall-fasttrack) a ogni push controllato, e una
  scansione settimanale `suite-health` esegue ogni script `test:*`/`smoke:*`
  registrato tramite un catalogo opt-out che apre un'issue tracciata in caso di errore.

## v0.9.158 - 2026-08-31

- L'hub Estensioni ora offre a Git, Memoria, Browser Use, Computer Use, Office
  e voce un flusso coerente di installazione, avanzamento, attivazione e disattivazione. I runtime
  opzionali vengono preparati su richiesta, Office può installare LibreOffice tramite il
  gestore di pacchetti della piattaforma, e disattivare la voce preserva gli asset scaricati.
- Il packaging del runtime desktop è più piccolo e deterministico: i payload delle funzionalità opzionali
  restano fuori dall'app di base, il codice runtime è preparato una sola volta, i deploy snapshot
  tollerano modifiche concorrenti, e la CI di rilascio condivide un'unica build
  runtime multipiattaforma con gate espliciti per Git e Computer Use.
- Studio preserva le bozze per elemento e rende resilienti alla navigazione la modifica
  del dettaglio, la selezione e le interazioni da tastiera. I controlli di utilizzo del contesto e
  dettatura vocale riportano inoltre il loro stato attuale in modo più coerente.
- La route OpenAI OAuth lascia per impostazione predefinita disattivato il prewarming del prompt WebSocket,
  evitando una richiesta di warmup non necessaria a meno che non sia esplicitamente abilitato.
- Terminal-Bench 2.1 pubblica il confronto completo `k=5` della Codex CLI con gli artefatti
  Harbor grezzi, verifica del commit sorgente, provenienza dei costi recuperati e
  generazione riproducibile dei report.

## v0.9.157 - 2026-08-31

- Browser Use guadagna una suddivisione host più piccola e affidabile tra schede, download,
  intercettazione, permessi, snapshot, segnalazione delle finestre di dialogo e ciclo di vita delle pagine.
  L'importazione del profilo Chromium ora include la decifrazione offline dei cookie App-Bound v20
  tramite l'importatore nativo incluso nel pacchetto senza esporre i segreti decifrati al
  renderer o all'agente.
- Computer Use è scomposto in moduli limitati di cattura, discovery, targeting,
  osservazione, input e worker. Una proprietà delle risorse più equa, uno stato post-azione
  più fresco, protezioni dell'input più rigorose e scenari di ripetizione ampliati rendono più veloci e sicure
  le sessioni native e Chromium di lunga durata.
- La Memoria passa a un runtime di embedding E5 compatto con backfill incrementale
  dal più recente, compressione e conservazione della cache, ranking lessicale consapevole del coreano e
  recupero dei worker inattivi. Il vecchio addon nativo dei token e il percorso più pesante del modello
  legacy sono rimossi dal runtime distribuito.
- Il recupero delle sessioni promuove il journal dei checkpoint a confine di ripresa
  durevole, preservando l'utilizzo del provider, gli ancoraggi di compattazione, il passaggio di consegne del recall e
  il replay del thinking di Anthropic attraverso interruzione, nuovo tentativo e riavvio senza
  duplicare il contesto.
- La creazione in Office aggiunge piani di composizione scritti dal modello, una libreria di design
  riutilizzabile, anteprima dei documenti e primitive portabili più ampie per Word, Excel e PowerPoint
  mantenendo i controlli di garanzia strutturali e renderizzati.
- Le superfici web desktop e mobile guadagnano Browser Use remoto, ricezione tramite share-target,
  notifiche push, modifica e anteprima di documenti più ricche, ripristino all'avvio più silenzioso
  e aggiornamenti della cache del service worker più prevedibili.
- La ricerca nativa ora limita i lease di inventario ampi e ammette in modo equo i lavori concorrenti di
  find, glob e grep. L'automazione del rilascio ricostruisce incrementalmente gli asset nativi
  e vocali modificati, verifica i sidecar pacchettizzati e riusa gli artefatti runtime
  di piattaforma invariati.

## v0.9.156 - 2026-08-29

- La creazione portabile in Office guadagna il rendering dei grafici e le metriche del testo, così più
  lavoro PPTX e XLSX si completa senza passare all'host Office COM.
- I contratti degli strumenti Browser Use e Computer Use sono rivisti insieme
  allo store delle impostazioni desktop, alla convalida IPC e alla formattazione degli strumenti nella trascrizione.
- Lo scorrimento virtuale del desktop ora segue i pacchetti upstream, e l'ancoraggio in basso
  della trascrizione si affida al differimento di scorrimento del core stesso.
- I deploy di sviluppo possono partire da uno snapshot congelato dell'albero di lavoro
  (`update:dev:snapshot`), il che permette a un'installazione di riuscire mentre altre sessioni
  continuano a modificare il repository invece di fallire il controllo dell'impronta degli input.

## v0.9.155 - 2026-08-29

- L'importazione di diapositive PPTX, la sostituzione di immagini e la creazione di dati di tabella ora vengono eseguite nel
  motore portabile, quindi quelle operazioni non richiedono più l'host Office COM.
- La creazione in Office guadagna moduli portabili di packaging, composizione, stile dei fogli e
  forme delle diapositive dietro la pipeline esistente di garanzia e qualità.
- Il tracciamento degli Obiettivi guadagna promemoria e gestione dell'estrazione del testo per le continuazioni,
  e il desktop mantiene sincronizzati i metadati di sessione con un budget di cache del renderer limitato
  per lo stato delle sessioni non lette.

## v0.9.154 - 2026-08-29

- Le sessioni Computer Use vengono recuperate su ogni percorso di uscita invece di dipendere da
  un timer unref'd che un runtime in uscita non fa mai scattare: l'arresto del daemon e dei worker
  le rilascia, una sessione in chiusura rilascia la propria, i worker host inattivi scadono sullo
  stesso clock dei claim di finestra che detengono, e una connessione client interrotta
  annulla l'input in corso anziché lasciarlo pilotare il desktop fino al
  timeout del comando. Il client riprova inoltre una volta contro un bridge ripubblicato, così
  il riavvio dell'app desktop non fa più fallire subito il comando successivo.
- Una pagina Browser Use andata in crash si ripristina al comando successivo invece di farlo fallire.
  I ref legati al documento morto vengono scartati con esso, così il recupero non può mai
  restituire coordinate di una pagina che non esiste più.
- La compattazione che gira tra un prompt e la richiesta al provider non si blocca più
  quando il runtime della memoria si ferma: la chiamata alla memoria recall-fasttrack è limitata per
  ogni chiamante, non solo per il percorso che si era trovato a cablare un timeout.
- Il parser delle voci nascoste di Windows Explorer divide l'output di attrib.exe con le regole
  dei percorsi Windows su qualsiasi host, e la sonda delle capacità dell'hook di commit ora funziona con
  le versioni di git che non concordano sul fatto che un nome di hook non nativo richieda un flag.
- Deploy smette di ricostruire runtime di piattaforma identici byte per byte. I sorgenti dei test escono
  sia dal pacchetto pubblicato sia dalla chiave della cache del runtime, così una modifica solo ai test
  colpisce la cache del runtime preparato invece di pagare una ricostruzione Windows di sette minuti. Le suite desktop vengono eseguite come job di gate paralleli, compresa una tappa Windows che
  finalmente esercita Computer Use nella CI, e la suite git da 240 secondi non
  fa più parte dell'esecuzione locale predefinita.

## v0.9.153 - 2026-08-28

- Computer Use su Windows ora esegue un ciclo di osservazione più ridotto in stile CUA: per impostazione predefinita
  vengono restituiti insieme un'accessibilità compatta e uno screenshot semplice,
  lo stato post-azione viene aggiornato subito, AX e OCR di fallback condividono un unico
  budget rigoroso di elementi, le acquisizioni inutilizzabili nere, bianche o non corrispondenti non
  emettono mai un frame di coordinate, le mutazioni invalidano i frame di pixel precedenti, un nuovo
  popup dello stesso processo diventa il target deterministico di verifica, i campi di testo
  Electron dell'app usano l'inserimento in background nativo del renderer, il recupero nomina
  un solo gradino successivo di escalation, e i tasti pericolosi che terminano la sessione, i payload shell
  o gli avvii di shell/script host sono bloccati al confine dell'host. Un dashboard Windows con 23 scenari ora copre
  percorsi nativi, Electron, Chrome, OCR coreano, secondo display, stato obsoleto, focus,
  popup, sicurezza e pulizia.
- Le osservazioni e i turni di Computer Use sono più veloci senza indebolire il confine
  dell'input: snapshot Win32 leggeri di transizione/frame, cattura della finestra esatta,
  accessibilità Chromium moderna limitata, polling di avvio adattivo, protezioni delle risorse
  di cattura e recupero verificato di focus/cursore sostituiscono la ripetuta enumerazione completa delle app
  e i fallback illimitati. La digitazione letterale su un elemento di destinazione può
  mettere a fuoco e digitare in una sola azione, e un OCR limitato può essere incluso nella
  cattura post-azione obbligatoria. La matrice finale 23 scenari × 10 sorgenti-host ha raggiunto
  230/230 successi semantici e ridotto la latenza p50/p95 di base degli scenari del
  90.55%/94.01%; una matrice di stress separata denso/minimizzato/target obsoleto ha superato
  40/40. Tutte le 30 ricatture post-azione ridondanti sono state rimosse, e le chiamate sono calate del
  36.84% nei cinque workflow di azioni raggruppabili. Il batching arbitrario di mutazioni
  resta non supportato.
- Computer Use ora espone un unico contratto rigoroso di 15 azioni invece di 28
  azioni sovrapposte o di uno schema piatto di campi opzionali. Osservazione/ricerca/zoom
  usano `capture`, il ciclo di vita di finestre e appunti usa campi di operazione, e un unico
  oggetto condiviso `capture_after` configura la verifica automatica. Una guida
  allineata ai riferimenti richiede target esatti e aggiornati, preferisce gli elementi semantici
  e mantiene Browser Use separato. Lo schema finale era di 2,644 token stimati
  prima delle estensioni di frontiera; il contratto di frontiera prima della rimozione ha superato
  36/36 scenari modello alla prima chiamata. L'attuale contratto a dispatch diretto è
  di 3,210 token stimati e 14,485 byte sul wire. Il `diagnose` di sola lettura
  riporta la prontezza di OCR/UIA di Windows senza pixel dello schermo; il `sequence` limitato
  si ferma su errore o transizione di target e restituisce un unico stato finale aggiornato;
  la rigorosa cardinalità delle chiamate impedisce mutazioni parallele su target diversi sia
  nella guida al modello sia prima del dispatch eager del runtime. Le chiamate `computer` extra
  nello stesso turno non vengono eseguite e ricevono un errore di recupero con stato aggiornato.
  La selezione in linguaggio naturale ha superato 4/4 catene di focus sicure e 4/4 confini
  di transizione. In 10 ripetizioni, una continuazione di due azioni ha usato il 50% in meno di
  chiamate e catture rivolte al modello, con la latenza p50/p95 in calo del 12.34%/32.31%.
  Le richieste di conferma di Computer Use rivolte al modello e di approvazione delle transazioni Office
  sono state rimosse; le azioni richieste dall'utente ora vengono eseguite direttamente mentre
  i pattern di tasti, payload e script host bloccati restano errori rigidi.
  L'utilizzo misurato del provider è di 5,150 token di input e 4,026 ms p50 per chiamata
  del modello. Uno schema post-osservazione di 12 azioni ha ridotto l'input del 18.16% con accuratezza
  27/27 ma è stato rifiutato perché ripetuti outlier di latenza e cambi di
  schema a metà ciclo violerebbero il contratto immutabile della cache del prefisso del provider.
  Le azioni semantiche con transizioni deterministiche della finestra esatta ora riportano
  una verifica confermata. Non resta alcun fallback con la vecchia forma di chiamata. Dopo un
  deploy di sviluppo, la convalida dell'app installata ha confermato che il `click(ref)` sinistro
  usa l'attivazione semantica e che un avvio per associazione di file nativa
  restituisce il suo target selezionato con stato aggiornato; marcatori e coordinate
  restano operazioni esplicite del puntatore.
- Browser Use può importare password, cookie e cronologia di Chromium, suggerire solo
  account mascherati per l'origine HTTPS corrente e compilare un modulo di accesso selezionato
  all'interno di un mondo CDP isolato senza esporre la password memorizzata al
  renderer, all'agente, alla diagnostica o ai log. Utilities ora usa come predefinita la prima
  scheda sul lato destro, migra la vecchia collocazione predefinita senza reimpostare i layout
  personalizzati, e include il punto di ingresso Browser.
- FastDirect ora calcola l'impronta, prepara, esegue il backup e ripristina atomicamente gli
  sidecar nativi dell'importazione del browser insieme a `runtime.asar`, così gli aggiornamenti
  incrementali di sviluppo non possono lasciare l'app installata senza il suo importatore.
- L'utilizzo del contesto della sessione ora registra uno snapshot canonico post-compattazione che
  sopravvive alla persistenza e al riavvio finché il turno successivo non lo invalida. Lo stato dell'Obiettivo
  e il recupero della compattazione restano coerenti tra servizi riavviati
  invece di ridipingere un utilizzo di token obsoleto o perdere lavoro riprendibile.
- La generazione di Office ora condivide un modello di contenuto semantico, controlli di garanzia
  strutturali e renderizzati, revisione contro la prompt injection, gate a checklist e una
  pipeline di rifinitura per Word, Excel e PowerPoint. I controlli di pagina/vista dei fogli di calcolo, la selezione
  della capacità dei template, la persistenza nativa dei dati dei grafici e la verifica
  live di salvataggio e riapertura rafforzano i documenti di qualità da rilascio.

## v0.9.152 - 2026-08-27

- La modalità Obiettivo può ora portare un obiettivo di lunga durata attraverso più turni con condizioni di
  completamento durevoli, controlli di pausa e ripresa, limiti di tempo, continuazione
  automatica, strumenti di gestione rivolti al modello e un'isola di stato Desktop
  con ambito di sessione.
- Browser Use e Computer Use per Windows sono disponibili come funzionalità integrate
  opzionali. Browser Use può ispezionare e operare su pagine in-app o in background,
  mentre Computer Use combina UI Automation, screenshot, tastiera, puntatore,
  scorrimento e azioni sulle finestre con input consapevole del DPI e protezioni di sicurezza.
- Il recupero del provider ora preserva l'ordine originale di ragionamento, testo e
  chiamate di strumenti attraverso gli stream Anthropic, Gemini, OpenAI e compatibili, compresi
  nuovi tentativi, turni bloccati, sessioni salvate, proiezione remota e compattazione.
- La compattazione avvia una nuova epoca della cache di lettura dopo aver modificato la trascrizione,
  e le sessioni esistenti sincronizzano gli strumenti runtime appena disponibili ai confini
  dei turni invece di mantenere un catalogo di strumenti obsoleto.
- La navigazione desktop e mobile è più pulita e prevedibile: i riavvii mobile
  partono da un solo Nuovo task mentre le riconnessioni mantengono i riquadri correnti,
  gli swipe dei riquadri funzionano su contenuti ricchi e overlay, e pagine laterali, estensioni,
  Markdown, etichette di stato e azioni finali condividono layout responsive più compatti.

## v0.9.151 - 2026-08-26

- Modificare un collegamento simbolico ora cambia il file a cui punta invece di essere
  rifiutato: patch ed edit seguono il collegamento in ogni motore, scrivono
  atomicamente accanto al vero target e lasciano intatto il collegamento stesso.
- Le esecuzioni headless e di benchmark non lasciano più database e processi temporanei
  in giro. Ogni esecuzione ottiene una radice runtime isolata, l'arresto attende il daemon
  di sessione invece di riportare il successo prima di esso, e i cluster orfani vengono
  eliminati all'uscita.
- La compattazione della conversazione mantiene tutto ciò che deve. La compattazione automatica, manuale e
  azzerata condividono un unico percorso, il riepilogo memorizzato apre con l'intera cronologia grezza
  alle spalle, e i turni più recenti sopravvivono letteralmente invece di essere
  tagliati da un limite di righe o dimensione.
- L'esplorazione legge il file originale prima di decidere come analizzarlo, contarlo o
  riassumerlo, così un'ipotesi sul formato non guida più la risposta.
- Rifiniture desktop: le immagini allegate si aprono nel visualizzatore di sistema, le righe di quota del
  pannello di utilizzo si leggono in un ordine naturale, e i pannelli di contesto e route
  perdono i loro bordi residui e i contorni di focus.
- I risultati di Terminal-Bench 2.1 sono ripubblicati da un'esecuzione `k=5` di tutti gli 89 task,
  con gli artefatti grezzi di verifica di ogni esecuzione pubblicata inclusi nel repository
  insieme all'harness e agli script delle metriche.

## v0.9.150 - 2026-08-25

- I risultati degli strumenti restano scorrevoli e onesti sulla dimensione: l'output delle ricerche e
  le letture multi-file restano entro un budget fisso invece di inondare una risposta di
  migliaia di righe, e un percorso che semplicemente non esiste — o un normale verdetto
  sullo stato del repository — torna come risposta anziché come errore
  che manda l'assistente in recupero.
- Le sessioni non portano più un'impronta del provider obsoleta attraverso un riavvio, e un
  nuovo messaggio risveglia subito un turno in attesa di un task in background, così
  una risposta arriva invece di restare dietro l'attesa.
- La selezione del testo del terminale si riprende da un trascinamento il cui pulsante è stato rilasciato
  fuori dalla finestra, e una selezione trascinata oltre il bordo superiore o inferiore
  segue il normale comportamento di inizio e fine riga invece di bloccarsi all'ultima
  colonna tenuta dal puntatore.
- La dettatura vocale chiede conferma prima di installare il proprio runtime, le schede
  degli strumenti e i frame dei diff si allineano sul tema condiviso, e dieci lingue
  dell'interfaccia sono aggiornate.

## v0.9.149 - 2026-08-24

- Le sessioni OpenAI OAuth ora parlano per impostazione predefinita la forma wire del client di riferimento:
  identità stabile di installazione e thread, la forma di richiesta più leggera sui modelli
  attuali, e gestione corretta per il provider di un socket che raggiunge il limite di durata
  a metà sessione.
- L'avvio della sessione riserva la sua connessione pre-riscaldata al primo turno solo
  quando il prompt che ha riscaldato corrisponde ancora, così un turno il cui ambiente o la cui
  superficie di strumenti è cambiato parte da zero invece di rinviare l'intera richiesta.
- Gli elenchi di directory restituiscono una prima pagina dimensionata per la scansione anziché un dump,
  e le ricerche sulla struttura del codice recuperano i corpi completi dei simboli solo quando serve l'
  implementazione esatta.

## v0.9.148 - 2026-08-24

- Le conversazioni desktop e mobile preservano bozze, cronologia, comportamento di follow,
  gesti dei riquadri e stato remoto in modo più affidabile, riducendo il trasferimento del relay
  e l'overhead di deploy del renderer.
- Le sessioni degli agenti recuperano stream del provider, compattazione, stato dei worker e risultati
  degli strumenti in modo più coerente, con esiti più chiari di conflitti Git e ambiente
  e telemetria di ricerca più accurata.
- L'input vocale guadagna un percorso di rilascio del runtime multipiattaforma verificato, mentre
  il recupero dalla memoria, la gestione dei processi nativi e la preparazione del runtime pacchettizzato
  sono rafforzati.
- L'automazione dei rilasci, il deploy FastDirect e i report dei benchmark ora riusano gli
  artefatti invariati e confrontano chiamate al modello, costo e contesto finale con
  una contabilità corretta per provider.

## v0.9.147 - 2026-08-21

- Le lunghe sessioni OpenAI ora mantengono intatti la catena di risposte e il pin dello stato del turno
  attraverso riconnessioni, riordinamento degli elementi e compattazione, così la cache del
  prefisso del provider sopravvive a una sessione invece di ripartire a metà task.
- L'avvio della sessione pre-riscalda il prefisso del provider e separa i dettagli dell'ambiente
  dal prefisso condiviso delle istruzioni, riducendo gli avvii a freddo e il caricamento ripetuto
  di contesto identico.
- Le regole d'uso degli strumenti si leggono più brevi con le stesse garanzie: le clausole di instradamento ora
  scompaiono insieme agli strumenti che nominano, e i risultati della shell sono classificati dal
  runner che li ha prodotti.
- Le schede degli strumenti desktop e i riepiloghi dei risultati sono localizzati, e l'indicatore del contesto
  riporta la stima post-compattazione invece del prefisso scartato.
- Le esecuzioni dei benchmark guadagnano preset di route veloci e un adattatore di riferimento grok CLI, così
  i numeri di riferimento provengono dagli stessi container e dallo stesso verificatore.

## v0.9.146 - 2026-08-21

- Le conversazioni web mobile ora mantengono stabili lo scorrimento touch, la misurazione del Markdown
  in streaming, gli swipe tra schede, i controlli compatti del composer e gli overlay responsive
  attraverso gesti nativi, rotazione e layout per schermi piccoli.
- Le sessioni possono portare un'intera conversazione nel modello attualmente selezionato
  quando rientra nel limite di contesto di quel modello, mentre l'utilizzo del contesto e i dettagli
  ereditati della route restano espliciti.
- I gruppi di strumenti della trascrizione preservano le chiamate originali, gli argomenti, gli output e
  lo stato di completamento per un'ispezione dettagliata, con anteprime delle immagini localizzate e
  una presentazione dell'attività più chiara.

## v0.9.145 - 2026-08-21

- Le sessioni web mobile ora mantengono stabili la scala nativa del viewport, il recupero dell'associazione, la proiezione
  dello stato remoto e lo scorrimento della trascrizione attraverso gesti touch,
  misurazioni delle righe in streaming, ripristini dell'app e connessioni lente.
- I riquadri desktop, gli aggiornamenti del controllo del codice sorgente, l'attività degli strumenti, le superfici dei comandi e
  lo stato delle sessioni si riprendono in modo più coerente preservando i layout responsive
  e un feedback più chiaro di caricamento o interruzione.
- L'instradamento degli strumenti degli agenti ora applica protezioni degli argomenti più strette, criterio di mutazione Git,
  gestione del prefisso del provider, proiezione delle prove e recupero dell'output della shell
  nel runtime condiviso e nella TUI.
- Gli strumenti di rilascio, benchmark, localizzazione e diagnostica ora convalidano i loro
  contratti con una copertura di regressione più ampia e report runtime più compatti.

## v0.9.144 - 2026-08-21

- L'interazione desktop ora segue in modo più affidabile il focus di tastiera e puntatore,
  migliora gli swipe dei riquadri mobile e la presentazione di trascrizione/stato, e riporta
  lo stato dei task shell in background con un recupero più sicuro.
- I riquadri dei diff Git rivelano subito il proprio stato di caricamento, uniscono
  gli aggiornamenti sovrapposti e rendono il testo del repository senza invocare i comandi
  diff esterni o textconv configurati.
- Solo è ora il workflow predefinito, le regole d'uso degli strumenti preservano le prove mentre
  raggruppano il lavoro in modo più serrato, e le finestre read/grep limitate riducono il contesto
  non necessario senza nascondere la paginazione.

## v0.9.143 - 2026-08-20

- L'esecuzione delle sessioni ora condivide un unico worker runtime supervisionato invece di un pool
  di shard di processi. Gli agenti in background restano in-process, le attese del provider cedono
  il loro slot locale di ammissione CPU, e i limiti di spawn a livello di macchina e il
  recupero dello stato di salute del runtime restano applicati.
- Le approvazioni dei dispositivi remoti compaiono solo mentre Impostazioni → Connessione è aperta,
  recuperano le richieste in sospeso all'apertura di quel pannello, e terminano solo dopo che il
  browser ha dimostrato la propria connessione E2EE autenticata.

## v0.9.142 - 2026-08-20

- Il packaging desktop per Linux convalida l'architettura di destinazione nella directory di prebuild ABI
  che `node-pty` carica effettivamente, mentre i pacchetti compilati per Windows e
  macOS mantengono il loro percorso di convalida `build/Release`.

- Le app web installate riprendono una sola approvazione desktop in sospeso attraverso i ricaricamenti, mentre il
  desktop sostituisce i prompt obsoleti, li fa scadere con la richiesta del relay, e
  accetta ogni decisione solo dopo che il servizio la conferma.
- FastDirect riusa i target di build aggiornati, una cache persistente del renderer di produzione,
  l'output del runtime preparato e un template di shell ASAR estratto. I deploy live del
  relay calcolano in modo indipendente le impronte delle modifiche a renderer/server e caricano
  solo i delta del renderer verificati prima dello swap atomico sul VPS.
- Il codice inline segue il carattere e la dimensione della prosa circostante, lasciando il colore come
  sua unica distinzione inline mentre i blocchi di codice delimitati restano monospazio.

## v0.9.141 - 2026-08-20

- La creazione di task desktop funziona con Electron 41 e Node 24: il router degli shard degli agenti
  ora copia gli export ESM immutabili del session-manager in una facciata scrivibile prima di installare
  i suoi override delle sessioni remote.

## v0.9.140 - 2026-08-20

- Le eliminazioni in Studio hanno effetto al primo clic: un'esecuzione terminata rilascia il suo
  slot della griglia non appena il suo asset è indicizzato, così eliminare quell'asset non
  fa più rivivere lo slot come tessera fantasma "generating". La galleria non è più
  limitata a 2,000 voci — un asset lascia lo store solo con un'eliminazione esplicita — e
  un'esecuzione che fallisce, parte senza job o perde il suo snapshot runtime
  ora lo riporta invece di girare in silenzio.
- Il selettore di schede mobile si legge come una griglia di card e guadagna un campo filtro solo
  quando l'elenco è abbastanza lungo da richiederne uno, mentre il chrome del telefono riformula i dischi del composer,
  l'isola di stato e i fogli dei pannelli in proporzioni touch e
  porta alla portata del dito i controlli visibili solo al passaggio.
- Un'app web installata può associarsi da sola: apre un URL di ingresso instradato sul dispositivo,
  chiede l'approvazione a quel desktop dietro un codice di due cifre mostrato su entrambi gli
  schermi, e riceve il materiale di associazione sigillato alla propria chiave usa e getta.
  I browser associati ora registrano quali corsie push leggono, così un telefono
  connesso non paga più per il traffico di terminale, editor e file che non mostra mai.
- Il server di ricerca code-graph serve i client a pipe condivisa con code di risposta per
  connessione e id di richiesta con ambito client, e termina da solo dopo una finestra
  di inattività così un proprietario terminato forzatamente smette di lasciare server caldi in giro.
- Le chiamate agli strumenti sopravvivono al rumore negli argomenti del provider: un percorso base opzionale omesso
  si risolve nel Progetto corrente invece di far fallire la chiamata, gli argomenti dei task
  sono ristretti all'azione scelta, e l'output di git mantiene il frame di avanzamento finale
  e la riga fatal finale invece di seppellire il motivo sotto i frame di
  ridisegno.
- Il renderer carica un solo catalogo della lingua dell'interfaccia invece di undici, stabilisce la
  lingua prima che il primo modulo dell'app venga valutato, e precarica un chunk di superficie alla selezione; /inherit porta una
  conversazione esistente in una nuova sessione sulla route attualmente selezionata.
- I crediti di terze parti sono portati da LICENSES e NOTICE soltanto.

## v0.9.139 - 2026-08-20

- Antigravity OAuth arriva come provider: un solo accesso Google espone Gemini 3.x
  e Claude tramite il gateway Cloud Code Assist, con accesso, rinnovo del token
  e failover degli endpoint secondo la forma esistente dei provider OAuth.
- Gli agenti ora hanno esattamente due stati, un modello fissato o spento, e Ricerca web
  risolve il Modello principale quando la sua route è lasciata non impostata.
- I browser associati raggiungono la superficie operativa del desktop — istruzioni di progetto,
  navigazione delle cartelle e luoghi, e il contratto git — tramite un unico modulo condiviso di
  convalida degli argomenti, mentre lo stato di sessione del relay viaggia come delta compatti con ambito client
  dentro frame E2EE binari.
- L'app web ora distribuisce asset brotli e gzip precompressi, trattiene i warmup in background
  e i font su collegamenti a consumo o lenti, ridimensiona gli allegati immagine e l'audio di dettatura
  prima del caricamento, elimina la sfocatura live dell'isola di stato fissata sui telefoni, e dipinge
  l'accento del marchio in blu Google.
- Il packaging di runtime e asar su Windows sopravvive agli script del ciclo di vita del repo e ai
  blocchi transitori dei file da parte dell'antivirus, e la riga di stato della TUI calcola direttamente il
  conteggio delle shell in esecuzione sul percorso istantaneo.

## v0.9.138 - 2026-08-19

- Le sessioni web remote ora usano sottoscrizioni con ambito client, frame E2EE binari,
  delta compatti di stato/catalogo, batching del terminale e sonde di latenza di disegno,
  riducendo il volume di trasferimento e preservando il recupero live su collegamenti lenti.
- Lo scorrimento della trascrizione web e l'input del composer restano visivamente stabili durante
  snapshot remoti concorrenti, cambi di sessione e rendering mobile.
- Il contesto runtime, il recupero delle richieste ai provider, le notifiche dei task in background
  e il ripristino dei completamenti sono rafforzati nelle sessioni di lunga durata.

## v0.9.137 - 2026-08-19

- Il recupero della riconnessione remota ora aggiorna i cataloghi delle sessioni e le corsie
  di trascrizione montate, e il controllo di aggiornamento apre il gruppo di pulsanti della barra del titolo.

## v0.9.136 - 2026-08-19

- Il ritirato impianto di messaggistica Discord/Telegram e di sessioni di canale è rimosso,
  mentre le barre di sistema mobile restano costantemente nere.

## v0.9.135 - 2026-08-18

- Il desktop ora preserva i layout dei riquadri, lo stato della barra laterale, la geometria dei pannelli e
  le bozze del composer attraverso ricaricamenti e riavvii FastDirect, con una copertura di
  regressione del renderer ampliata.
- L'esecuzione della shell ora rafforza la pulizia dell'ambiente, lo standby caldo, il recupero del
  completamento in background, la gestione dei processi nativi e l'instradamento degli strumenti nelle
  sessioni interattive e headless.
- Le release Linux dello spawn nativo sono collegate staticamente, la ricerca nel grafo e i report di recall
  sono rafforzati, e l'instradamento di Terminal Bench e gli strumenti di report sono
  aggiornati.

## v0.9.134 - 2026-08-17

- Il desktop ora distribuisce il marchio selezionato, un editor unificato delle route dei modelli con
  parametri del modello e ordine dell'elenco persistente, e decomprime node-pty accanto al
  daemon pacchettizzato.
- La compattazione delle sessioni è vincolata rigidamente dal proprietario: le sessioni degli agenti restano semantiche,
  le sessioni utente usano recall-fasttrack. Le impostazioni non elencano più le Memorie core
  (vivono nel progetto), e l'inventario di accettazione di Windows corrisponde.

- Le integrazioni di provider e strumenti ora includono il ciclo di vita OAuth e il recupero dei token
  per Anthropic, Cursor, Grok e OpenAI, la normalizzazione degli schemi degli strumenti specifica per Grok,
  e il fan-out scomposto di percorsi/pattern di search e grep.
- L'orchestrazione delle sessioni e i workflow della TUI ora applicano l'ambito della sessione proprietaria,
  preservano le schede di consegna completata e di completamento in background attraverso i ripristini,
  mantengono i prompt in coda esternalizzati e classificano gli esiti tra errori
  di comando, errori degli strumenti e mancate corrispondenze benigne.
- La navigazione dell'area di lavoro desktop ora preserva i titoli delle sessioni dei riquadri durante le interazioni
  di trascinamento, aggiunge nuovi tentativi di ripristino dell'area di lavoro all'avvio a freddo che impediscono
  la perdita di schede, e aggiorna i pannelli di onboarding e di configurazione delle capacità.

## v0.9.133 - 2026-08-16

- La proiezione delle prove solo per provider ora assegna alias ai percorsi di file tipizzati ripetuti
  all'interno delle epoche di mutazione, preservando gli envelope esatti degli strumenti e i percorsi
  ricostruibili e riducendo il contesto cumulativo nelle sessioni lunghe.
- L'esecuzione di Git ora condivide un unico criterio di mutazione tra orchestrazione e
  proiezione delle prove, serializza le scritture a livello di repository rispetto alle modifiche dei file,
  usa processi nativi di proprietà dell'albero e rende annullabili i lock in coda.

## v0.9.132 - 2026-08-16

- L'esecuzione degli strumenti ora espone lo stato di uscita completo della shell, aggiunge una superficie Git
  dedicata, rafforza la creazione atomica delle patch e la diagnostica, e migliora l'
  integrità di ricerca, elenco, code-graph e grafo nativo sotto carico concorrente.
- La compattazione delle sessioni, il recupero di provider/immagini, il tracciamento delle prove, lo stato di salute degli shard
  e la pulizia del runtime Lead ora preservano lo stato attraverso i guasti senza mascherare
  i worker degradati né innescare lavoro di fallback non necessario.
- L'instradamento desktop, l'attività degli agenti, lo stato dei riquadri ripristinati e il rendering
  del Markdown in streaming ora restano reattivi e visivamente coerenti nelle conversazioni
  live e riprese.

## v0.9.131 - 2026-08-14

- I gate di rilascio ora vengono eseguiti automaticamente con selezione incrementale dei percorsi, i runtime
  di piattaforma desktop si preparano prima del packaging, le build del grafo nativo usano un
  profilo riproducibile più veloce, e il deploy web/relay di produzione include
  rollback atomico e verifica di hash e stato di salute.
- Le corsie di rilascio desktop ora si pacchettizzano non appena il loro runtime corrispondente è pronto,
  le cache del compilatore del grafo restano isolate tra le build di riproducibilità, le installazioni
  del relay sono fissate dal lockfile, e i tempi di rilascio avvisano sulle regressioni del 10%.
- La pulizia degli agenti non scambia più le proiezioni del pool Lead per worker figli, così
  eliminare un altro runtime non può chiudere la conversazione desktop attiva né
  scartare un messaggio di follow-up accettato.

## v0.9.130 - 2026-08-14

- Il recupero di provider e sessioni ora classifica in modo coerente i guasti transitori degli stream,
  ritenta i turni rifiutati per immagini senza perdere l'intento dell'utente, e
  preserva interruzione, riepilogo e stato dell'esito terminale attraverso i trasporti Gemini
  e OpenAI.
- I guasti degli strumenti sono persistiti senza inquinamento dalle tracce di test, il criterio shell evita
  falsi positivi su script tra virgolette, e i percorsi nativi di search/read/list/stat condividono
  lavoro annullabile preservando l'invalidazione fresca del watcher e il comportamento esatto di
  grep/glob su file sotto carico.
- Studio desktop, utilizzo, attività degli agenti, layout dei riquadri, localizzazione e presentazione
  dei tag dei worker ora restano allineati tra sessioni ripristinate e live.

## v0.9.129 - 2026-08-14

- L'exec headless ora esegue per impostazione predefinita una vera superficie solo: gli strumenti di ricerca web e
  memoria restano spenti a meno che --web-search / --memory non li riattivino, i
  processi figli della shell ereditano un proxy no-egress imposto (il loopback resta
  raggiungibile), e la riga di ambiente della sessione dichiara network=offline così
  i modelli non tentano mai l'accesso al web.

## v0.9.128 - 2026-08-14

- Gli strumenti di esplorazione ora terminano al round di ricerca: grep spende il suo budget di output
  su blocchi sorgente ordinati (prima le corrispondenze dei rami rari), find scarta i
  risultati fuzzy fatti solo di rumore, e gli outline dei simboli di code_graph filtrano prima di
  limitare e rispettano le richieste di corpo.
- La guida agli agenti raggruppa una chiamata meglio instradata per incognita invece di un
  fan-out speculativo multi-strumento, riducendo di un terzo l'uso di token dei benchmark senza
  variazioni del tasso di successo.
- Rafforzamento del recupero delle sessioni e della resilienza del runtime nella ricerca nativa,
  nel contratto della shell e negli strumenti read/list.

## v0.9.127 - 2026-08-14

- I binari nativi ora hanno un'unica casa canonica in GitHub Releases: npm distribuisce
  solo la CLI, mentre le esecuzioni della CLI verificano e mettono in cache gli asset su richiesta e le build Desktop
  incorporano gli stessi asset di piattaforma verificati.

## v0.9.126 - 2026-08-14

- La ricerca nativa ora gestisce l'intero contratto interno grep/find, preserva
  gli errori di recupero delle regex, e sovrappone la ricerca del primo turno al warmup del code-graph.

## v0.9.125 - 2026-08-13

- L'esecuzione di shell e task in background ora usa un unico gestore di processi nativo con hash fissato
  su Windows, Linux e macOS, senza fallback su ambiente, build locale,
  registro di file, shell in standby o processo Node.
- I percorsi nativi di ricerca, patch, download, media, recall, webhook e sessione ora
  impongono risorse limitate, una proprietà più rigorosa e controlli rafforzati su trasporto e
  catena di fornitura dei rilasci.
- L'estrazione del runtime della Memoria ora accetta i link verificati interni all'archivio rifiutando
  comunque path traversal, link esterni e voci tar speciali.
- Il comportamento di progetti, terminale, aggiornamenti, associazione remota, relay e riquadri del desktop
  ora include le correzioni consolidate di sicurezza, recupero e layout responsive.

## v0.9.124 - 2026-08-12

- L'attività degli agenti desktop ora raggruppa ogni sessione attiva indipendentemente dalla
  scheda in primo piano, mentre i riquadri di sessione ripristinati si pre-riscaldano correttamente e le sessioni
  esistenti accettano input successivo senza attendere la conferma dell'host.
- Il trasporto delle sessioni di desktop e daemon ora sopravvive alle race di avvio, alle sessioni di controllo
  obsolete, alla perdita transitoria del socket e al recupero dello stream sul posto
  mantenendo la proprietà remota globale al cambio del focus della sessione.
- Le preferenze di commit Git ora separano l'esempio visibile dalle istruzioni
  per l'IA, serializzano i salvataggi sovrapposti, e convalidano e poi correggono l'output
  Conventional Commit prima di accettarlo.
- La memoria core ora rispecchia il contesto curato e generato in un file atomico
  protetto da revisione così le sessioni possono caricare memoria con ambito senza avviare a freddo
  il runtime della memoria, con le mutazioni che aggiornano lo specchio.
- L'ancoraggio della trascrizione TUI e la gestione della selezione con Esc evitano salti visivi
  e ripristini accidentali della coda, mentre il fallback di rifiuto di Terminal-Bench segue
  il motivo di terminazione del runtime anche dopo la narrazione in streaming.

## v0.9.123 - 2026-08-12

- La configurazione dei provider desktop ora recupera le sessioni di controllo obsolete senza esporre
  errori di trasporto grezzi, e la cronologia dei prompt si attiva solo da una bozza vuota.
- La ricerca dei percorsi evita scansioni complete a freddo dell'albero, unisce i prewarm del watcher, e
  stringe le scadenze della ricerca nativa, la concorrenza in blocco e gli snapshot dei processi.
- La guida al timeout della shell asincrona ora distingue il lavoro in background illimitato dalle
  scadenze di kill esplicite.

## v0.9.122 - 2026-08-11

- Le regole di instradamento degli strumenti ora centralizzano le convenzioni dei percorsi, rimuovono la guida
  duplicata sul batching e richiedono l'ispezione di sola lettura solo quando le prove sono a rischio.
- Il preflight dei benchmark Anthropic ora risolve correttamente gli import del provider dagli snapshot
  temporanei isolati dell'harness.

## v0.9.121 - 2026-08-11

- Le regole di esecuzione degli strumenti e la diagnostica della shell ora distinguono le mancate
  corrispondenze di percorso conclusive, si fidano degli envelope verificati, mantengono i controlli dei valori nello stesso turno e
  fanno emergere i fatti command-not-found da stderr.
- La virtualizzazione della trascrizione desktop ora fissa gli estremi della selezione di testo nativa
  durante l'autoscroll del trascinamento, mentre i launcher delle utilità allineano icona e testo
  in righe dimensionate sul contenuto.

## v0.9.120 - 2026-08-11

- I task shell in background ora mantengono la loro sessione proprietaria e il daemon dopo che ogni
  vista si è staccata, così l'espulsione per inattività non può annullare il task prima che il suo completamento
  venga consegnato.

## v0.9.119 - 2026-08-11

- Le build di riproducibilità Native Graph e Token ora vengono eseguite su runner indipendenti
  in parallelo, mentre i caricamenti DMG e ZIP per macOS Intel si sovrappongono e abbandonano
  tempestivamente i trasferimenti bloccati.
- La navigazione dei progetti desktop, le superfici delle utilità, il focus della trascrizione e il comportamento della
  virtualizzazione vendorizzata sono rifiniti insieme a stili di esecuzione degli strumenti più stretti
  e al riuso dei processi del filesystem.
- La gestione degli allegati Discord e Telegram preserva la consegna di media limitata
  e convalida direttamente il comportamento dei caricamenti Telegram.

## v0.9.118 - 2026-08-11

- Il desktop consolida Agenti, Ricerca e Source Control nel dock delle utilità,
  mantiene selezionato Utilities mentre avvia strumenti, e allinea il trattamento di avvisi
  e errori tra le schede degli strumenti ripristinate e live.
- L'elenco dei file e la ricerca nativa ora uniscono l'enumerazione concorrente, supportano
  richieste persistenti annullabili e snapshot dei processi, e preservano il comportamento di
  fallback limitato sotto un forte fan-out sul filesystem.
- Il batching di code-graph, il riuso dello standby di PowerShell, il tracciamento dell'albero dei processi shell
  e l'invalidazione della cache sono rafforzati contro lavoro concorrente e stato obsoleto.

## v0.9.117 - 2026-08-11

- L'invio dei prompt desktop ora supporta l'accodamento immediato con Invio e il ripristino preciso
  con Esc di testo e allegati in sospeso, mentre lo scorrimento della trascrizione
  differisce le correzioni del virtualizzatore durante il movimento attivo del lettore.
- Desktop Utilities ora presenta launcher diretti per Studio, Terminale ed Explorer
  con descrizioni localizzate, mentre la barra delle attività usa l'identità creativa
  di Utilities e una presentazione dell'utilizzo rinnovata.
- Le azioni di canale rivolte al modello ormai obsolete e il loro impianto di provider-dispatch
  sono rimossi così il catalogo di strumenti pubblicizzato corrisponde alla superficie runtime.
- La guida all'esecuzione degli strumenti stringe le prove in batch e la verifica nello stesso turno,
  mentre le raffiche concorrenti di filesystem, grafo, patch e shell guadagnano la gestione
  limitata di threadpool, corsie di spawn e pressione di raggiungibilità.

## v0.9.116 - 2026-08-11

- L'analisi dei round H5 di Terminal-Bench aggiunge le tracce dei task premiati e i conteggi aggregati
  dei round per il confronto finale ad alto sforzo.

## v0.9.115 - 2026-08-11

- L'analisi dei round H4 di Terminal-Bench registra le sonde dei task riusciti ad alto sforzo
  e la loro cadenza di recupero, patch e verifica.
- La guida all'esecuzione degli strumenti ora tratta i fatti del task e i controlli comprovati come stato
  noto durevole e mantiene la verifica delle patch nello stesso turno di esecuzione.

## v0.9.114 - 2026-08-11

- Le identità di strumenti ipotizzate ora vengono verificate prima delle chiamate dipendenti, con un'analisi
  dei round H3 di Terminal-Bench che registra i pattern di recupero risultanti.

## v0.9.113 - 2026-08-11

- La guida agli strumenti ora raggruppa campioni di prove distinti ed evita attivazioni ridondanti
  di strumenti differiti o di progetto, con l'analisi dei round di Terminal-Bench che
  cattura i pattern residui di sonde seriali.

## v0.9.112 - 2026-08-11

- Le superfici di utilità, attività, trascrizione, impostazioni e repository del desktop sono
  semplificate attorno a una configurazione mirata delle funzionalità e a regressioni compatte.
- Il recupero dei provider, la diagnostica di shell/elenchi e la verifica dei rilasci sono
  consolidati in suite più piccole critiche per la spedizione senza indebolire i loro contratti di
  trasporto, asset o packaging.

## v0.9.111 - 2026-08-11

- La navigazione del repository ora usa direttamente la superficie di strumenti integrata senza un
  agente explorer separato, riducendo l'overhead di instradamento e la configurazione legacy.
- Le decisioni di nuovo tentativo di OpenAI WebSocket preservano gli errori attuali di autenticazione, throttling e
  annullamento, mentre il recupero del trasporto delle sessioni e la deduplicazione dei completamenti
  sono rafforzati.
- Il batching degli strumenti, il fan-out del grafo, la segnalazione dell'avanzamento e il comportamento di trascrizione,
  impostazioni e dock delle utilità del desktop sono semplificati con regressioni mirate.
- I profili Terminal-Bench 2.1, le esecuzioni riprendibili, gli snapshot immutabili dell'harness e
  la contabilità dei costi sono stretti per confronti nativi riproducibili.

## v0.9.110 - 2026-08-11

- I trasporti dei provider ora limitano gli stalli non-stream di Anthropic, distinguono i
  guasti di trasporto ritentabili dai rifiuti del modello, preservano la continuità del ragionamento
  OpenAI al recupero e pre-riscaldano le sessioni WebSocket compatibili.
- Gli strumenti patch, list e shell recuperano in una sola chiamata le discordanze univoche di percorso o contesto
  mantenendo le protezioni su ambiguità, collegamenti simbolici e comandi distruttivi.
- Il completamento dei titoli delle sessioni e la gestione del fallback della sorgente Markdown sono più
  resilienti, con regressioni mirate su provider, renderer, strumenti e instradamento.
- La diagnostica di Terminal-Bench 2.1, le baseline native eque, la contabilità dell'utilizzo e
  gli esperimenti riproducibili di replay del ragionamento sono ampliati.

## v0.9.109 - 2026-08-10

- I comandi shell che terminano con uscita diversa da zero sono trattati come risultati di comando
  anziché come errori dello strumento, con stato coerente tra runtime e TUI.
- L'instradamento degli strumenti, i limiti dell'explorer, i contratti degli stili di output e le loro suite
  di regressione sono stretti per evitare lavoro ridondante preservando report concisi
  rivolti all'utente.
- Le radici delle patch compatte ora stabiliscono sia il confine di scrittura sia il sistema di coordinate
  dei percorsi relativi, con una guida al recupero più chiara.

## v0.9.108 - 2026-08-10

- L'analisi delle patch compatte accetta i wrapper legacy Begin/End attorno alle sezioni
  compatte lasciando invariato l'input V4A canonico.

## v0.9.107 - 2026-08-10

- Le sessioni di automazione non interattiva e di benchmark usano esplicitamente il contesto di approvazione
  implicita, mentre i workflow interattivi mantengono il loro gate di approvazione dell'utente.

## v0.9.106 - 2026-08-10

- I client MCP, la scoperta degli strumenti, le istruzioni, l'esecuzione, l'aggiornamento differito e
  lo smantellamento sono isolati per ambito runtime così server con lo stesso nome non possono trapelare
  tra sessioni concorrenti o agenti standalone.

## v0.9.105 - 2026-08-10

- L'accesso remoto è solo tramite app web: il ritirato pacchetto Capacitor/Android,
  le route di download dell'APK, gli hook della shell nativa e il collegamento delle versioni di rilascio mobile
  sono rimossi, mentre il deploy del relay guadagna un passaggio esplicito di staging del renderer.
- Le chiamate degli strumenti ora normalizzano gli input del progetto corrente in percorsi relativi compatti,
  rifiutano in modo coerente ambiti non corrispondenti o ridondanti e preservano la parità
  tra i contratti di shell, patch, grafo, explore e degli strumenti integrati.
- Il report del contesto separa l'utilizzo visibile al provider dalla pressione di compattazione
  e dalla riserva configurata, mentre il thinking adattivo di Anthropic lascia la sua modalità di visualizzazione
  all'API a meno che un operatore non la sostituisca esplicitamente.
- Le bozze dei nuovi task mantengono la propria scheda di progetto quando si seleziona o registra un
  progetto, e i cambi Fast riusciti della sessione preimpostano la bozza corrispondente successiva
  senza sostituire una scelta di modello diversa.

## v0.9.104 - 2026-08-09

- L'instradamento degli strumenti ora localizza una sola volta le coordinate ignote del repository, assegna ogni
  sfaccettatura di prova a un solo strumento dedicato, raggruppa solo chiamate indipendenti, e
  mantiene le modifiche al testo e la verifica dietro la barriera di esecuzione delle patch.
- L'ispezione delle directory espone dotfile e metadati dei file senza esplorazione
  Shell, mentre i workflow senza delega omettono il brief Lead inutilizzato e
  usano una superficie di strumenti più piccola e allineata alle capacità.

## v0.9.103 - 2026-08-08

- Le superfici di navigazione, composer, Studio, impostazioni e trascrizione del desktop ora
  condividono un layout responsive più stretto, con un inseguimento dello scorrimento virtuale più solido,
  gestione dei file locali e una copertura di regressione DOM ampliata.
- Il renderer remoto viene distribuito come app web installabile con un manifest stabile,
  icona e service worker solo di rete, mentre il relay serve quegli asset
  con i tipi di contenuto richiesti per manifest e service worker.
- L'esecuzione Solo non porta più le definizioni di agente obsolete per debugger, task dello scheduler o
  gestore di webhook e rimuove il loro protocollo di instradamento/cache ormai superato, mantenendo i servizi integrati
  separati dagli agenti personalizzati modificabili.
- La generazione di immagini Codex ospitata seleziona esplicitamente lo strumento immagine per i modelli
  supportati, con copertura mirata del corpo della richiesta.

## v0.9.102 - 2026-08-08

- Incremento di versione di manutenzione; nessuna modifica funzionale rispetto a v0.9.101.

## v0.9.101 - 2026-08-08

- Esc ora richiama nel composer i messaggi in coda ancora non elaborati
  prima di qualsiasi altra cosa — prima l'ordine della coda — così un Esc a metà turno modifica
  il follow-up in attesa invece di interrompere il turno; una seconda pressione annulla comunque.
- I workflow sono pure definizioni di stile di lavoro: i pacchetti non portano più un elenco
  di agenti. Ogni agente definito (integrato e personalizzato) è disponibile a qualsiasi workflow
  che delega, Solo resta privo di delega tramite `delegation: none`, e
  l'eliminazione di un agente personalizzato lo rimuove da ogni superficie in una volta sola, compreso lo
  spawn per nome.
- Impostazioni → Generale ha guadagnato interruttori indipendenti per Ricerca web, Explorer e Memoria;
  Memoria ora controlla gli strumenti memory/recall più l'iniezione della memoria core,
  mentre i cicli di memoria in background sono passati a Contesto come interruttore a sé.
- Le esecuzioni di ruolo headless e le sessioni di bench partono con explorer, ricerca web e
  memoria spenti (superficie classica) e si riattivano per esecuzione tramite flag o
  variabili MIXDOG_FEATURE_*.
- La policy condivisa degli strumenti elimina il round obbligatorio di verifica dopo la modifica,
  prende la prova sufficiente più economica per ogni ricerca e definisce explore come una
  semplice ricerca nei sorgenti su alberi di sorgenti e file con un solo target concreto per
  query.

## v0.9.100 - 2026-08-07

- Lo stile del comando di contesto non dipende più dall'apertura preventiva delle Impostazioni né
  collide con la classe di contesto globale di Monaco, e il riaggancio della trascrizione non
  annulla più un piccolo movimento della rotellina del lettore.
- I packager desktop ora ripristinano i download npm con una chiave di cache solo per le dipendenze,
  così i timbri di versione del rilascio non avviano a freddo ogni installazione di piattaforma.
- Le bozze nascoste sono trattate come lavoro riprendibile anziché come release pubblicate,
  evitando che i rilasci falliti consumino una versione patch in più.

## v0.9.99 - 2026-08-07

- La tipografia della trascrizione desktop ora separa contenuto, stato operativo e
  metadati in una gerarchia più stabile, mentre Fast usa un'icona compatta con stato.
- Il recupero dell'explorer ora fa il fan-out una volta di ogni sfaccettatura concreta del localizzatore, preserva
  letteralmente i percorsi restituiti e interrompe il recupero limitato invece di restituire un
  ancoraggio debole o ricostruito.
- Le letture sincrone del catalogo dei modelli non avviano più una richiesta di rete globale implicita.
  Il warmup della sessione resta l'unico proprietario dell'I/O del catalogo remoto, così i
  trasporti iniettati dal provider restano ermetici su un'installazione a freddo.
- La corsia di rilascio isolata ora prepara esplicitamente un unico runtime nativo di code-graph verificato
  invece di dipendere da un binario ambientale lasciato da un job precedente.
- Gli asset di rilascio per macOS Intel usano upload HTTP/1.1 limitati, file per file, con
  controlli di completamento remoto e nuovi tentativi, evitando che un singolo trasferimento CLI bloccato
  trattenga l'intero rilascio indefinitamente.
- Il recupero dei rilasci non pubblicati della stessa versione ora riversa le sue note accumulate
  in quella versione prima di pubblicare invece di lasciare il lavoro distribuito marcato
  come Unreleased.

## v0.9.98 - 2026-08-07

- L'associazione remota del browser ora stabilisce un canale autenticato cifrato end-to-end
  prima che qualsiasi stato di sessione, dato del terminale o payload RPC possa attraversare il
  relay; le corsie media non cifrate restano chiuse.
- Gli allegati desktop preservano identità e metadati dei file attraverso il confine
  di sessione, con estrazione limitata di immagini/PDF e normalizzazione condivisa dei media
  per gli input dei provider.
- L'onboarding desktop e i relativi testi delle impostazioni sono localizzati in ogni lingua
  distribuita, mentre la composizione IME, il follow della trascrizione virtuale e
  i controlli della fast mode si comportano in modo coerente nei riquadri di lunga durata.
- Il recupero delle sessioni, la consegna dei messaggi in sospeso, la cache del catalogo dei provider, la generazione
  dei titoli, gli snapshot dei worktree e le metriche runtime limitate sono stretti
  attorno al servizio di sessione unificato.
- La convalida del rilascio è divisa in corsie parallele, la compilazione desktop si sovrappone
  ai gate, i runtime preparati sono messi in cache, e i pacchetti di piattaforma vengono caricati su una sola
  bozza nascosta prima della pubblicazione atomica. Le dipendenze solo-renderer non sono più
  duplicate nell'archivio desktop, riducendo l'installer Windows di circa un terzo.

## v0.9.97 - 2026-08-07

- Il protocollo di sessione 1 ora porta un indice di compatibilità esplicito, permettendo ai
  client più recenti di rifiutare daemon più vecchi mentre i client più vecchi possono collegarsi tramite la
  superficie di compatibilità supportata senza stack engine/backend paralleli.
- I flussi desktop, terminale, canale, OAuth e memoria ora condividono il daemon di sessione
  unificato a livello di macchina; i trasporti engine/backend obsoleti, i fallback
  e gli shim di compatibilità sono stati rimossi dalla linea di sviluppo.
- La proprietà delle sessioni e i gate del carico degli strumenti ora coordinano il lavoro parallelo di shell,
  patch, read, code-graph, memoria e canale con ammissione equa,
  I/O duplicato ridotto e una copertura più solida di annullamento/recupero.
- Il focus multi-riquadro del desktop, il trascinamento delle schede, lo stato di revisione, le notifiche, i nomi
  dei provider, la diagnostica dell'updater e il packaging degli aggiornamenti di sviluppo sono stati
  stretti, con test di regressione ampliati per renderer e trasporto delle sessioni.
- I comandi di riproduzione di Terminal-Bench e la convalida dei costi ora puntano
  all'esatta esecuzione archiviata e falliscono chiaramente quando un insieme di prove richiesto è assente.

## v0.9.96 - 2026-08-07

- La disciplina di rilascio ora richiede che ogni pacchetto dell'app sia pre-incrementato quando
  cambia il protocollo wire dell'engine, mantiene sincronizzate le versioni dei workspace e
  pubblica quell'identità in sospeso senza un secondo incremento accidentale.
- Le superfici di sviluppo e installate continuano a condividere lo store esistente di dati e
  autenticazione; la disciplina di protocollo/versione impedisce lo sfasamento del daemon alla stessa versione
  senza nascondere le credenziali dietro un nuovo profilo.
- La convalida dei rilasci ora controlla il packaging di piattaforma e rimuove un'esecuzione duplicata
  di code-graph, evitando cinque costosi job di pacchetto quando un gate mirato fallisce.
- I conflitti di protocollo del desktop ora spiegano il percorso di recupero aggiorna/chiudi-e-riapri
  invece di far emergere un'eccezione grezza del trasporto di sessione.
- Il daemon unificato del protocollo 1 rimuove l'host di sessione desktop duplicato,
  ripristina il comportamento di riconnessione/risincronizzazione del daemon e preserva il lavoro completato degli strumenti
  attraverso i confini di timeout e annullamento.

## v0.9.95 - 2026-08-06

- Un processo globale della macchina possiede ogni sessione live, e il TUI del terminale più
  ogni finestra desktop si collegano come viste su un trasporto HTTP+SSE 127.0.0.1, così
  non c'è alcun ruolo proprietario/spettatore da negoziare tra le superfici.
- I prompt inviati non possono più andare persi tra le superfici. L'invio di una vista del daemon
  mantiene la sua risposta sincrona ma viene ritentato finché l'engine non lo prende
  (e riconsegnato dopo un riavvio del daemon), un invio in live-share viene
  confermato dal proprietario e ripiega sullo spool durevole quando viene
  rifiutato o non confermato, e la coda scarta un id di invio riconsegnato
  invece di pubblicare il messaggio due volte.
- Modifica cross-client: riprendere una sessione che un'altra vista già detiene adotta
  quell'engine live invece di caricare una seconda copia, i frame dell'engine si diffondono a
  ogni vista, e un engine termina solo con il suo ULTIMO spettatore — così un terminale e
  una finestra desktop possono guidare una sessione turno per turno.

## v0.9.94 - 2026-08-05

- La barra delle schede del desktop restringe le schede insieme verso i minimi attivi/inattivi
  con ogni scheda visibile invece di scorrere, e le shell touch si comprimono in un
  elenco di selezione con titolo + conteggio.
- Il markdown in streaming ripara la coda live (`**`, `` ` ``, `~~` non chiusi)
  e limita il blocco di geometria dei blocchi di codice delimitati al proprio chunk, così titoli, elenchi
  e grassetto vengono formattati mentre il modello sta ancora scrivendo.
- La revisione del turno è passata nella timeline scorrevole (i diff del turno viaggiano con il
  thread), ponendo fine allo spostamento dello stack del composer all'ingresso nella sessione; gli
  avvisi di tono warn ora usano la coppia di stato ambra invece di quella neutra.
- La banda della didascalia nativa è trasparente così la barra del titolo DOM e gli scrim delle finestre
  la oscurano direttamente; la coppia ◀ ▶ di ciclo dei riquadri è ritirata (Alt+Sinistra/Destra mantiene
  il ciclo del focus) e le finestre dei progetti detengono il claim di oscuramento della barra del titolo.
- La cattura della UI desktop guida Nuovo task e Impostazioni tramite Ctrl+N / Ctrl+,,
  fissa la lingua di cattura e verifica il layout stretto delle impostazioni a 360px.
- Rifiniture della finestra di trascrizione TUI e dell'harness di jitter, più sonde di race
  nella selezione delle sessioni desktop.

## v0.9.93 - 2026-08-04

- Audit delle dipendenze portato a zero in core e desktop: `npm audit fix` per
  fast-uri, ip-address, hono/@hono/node-server, undici radice e
  brace-expansion; l'override annidato di undici di discord.js alzato a 6.28.0;
  l'override desktop `dompurify` `^3.4.12` elimina il lotto XSS di Monaco.
- Audit delle funzionalità del README: sezione workbench desktop, dettaglio del sottosistema di memoria,
  associazione QR del relay, cron con ore silenziose e trascrizione Whisper locale,
  sessioni parallele nei riquadri, procedura guidata di onboarding.
- Discord: rimosso l'ultimo comando slash registrato (`/stop`); l'avvio continua a
  cancellare gli insiemi di comandi globali/di guild obsoleti.
- Terminal-Bench 2.1: risultati corretti, grafici di confronto sostitutivi e
  script di riproduzione/verifica.
- CI: Deploy è ora l'unico punto di ingresso per i rilasci (supply chain dei token
  integrata, scorciatoie del push di tag rimosse) con un gate di rilascio del changelog.
- Versioni dei pacchetti unificate a 0.9.92 (mobile/relay allineati) e cronologia del
  repository compattata in una radice pulita.

## v0.9.92 - 2026-08-02

- Rilascio di base: pacchetto npm, installer desktop e asset nativi della
  supply chain (runtime, patch, graph, token, runtime vocale).

