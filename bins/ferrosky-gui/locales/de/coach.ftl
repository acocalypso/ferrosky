## Guiding Coach: sessions, findings, live hints, guide algorithms and reports.

## API failures (shared with other views through coach::ApiError).

coach-error-busy = Gerade nicht möglich: { $detail }
coach-error-unsupported = Mit diesem Guider nicht verfügbar (PHD2 wird nicht unterstützt): { $detail }
coach-error-not-found = Nicht gefunden: { $detail }
coach-error-rejected = Die Werte wurden abgelehnt: { $detail }
coach-error-unreachable = Ferrosky ist nicht erreichbar ({ $error }).

## Severity, steps, states and other daemon codes.

coach-severity-good = Gut
coach-severity-warning = Warnung
coach-severity-problem = Problem
coach-severity-info = Hinweis
coach-step-camera-check = Kameratest
    .tooltip = Kombinationen aus Belichtungszeit und Gain: SNR, HFD, Jitter
coach-step-calibrating = Kalibrierung
coach-step-drift = Drift
    .tooltip = Drift ohne Guiding, Seeing und periodischer Fehler
coach-step-mount-response = Reaktion der Montierung
    .tooltip = Reaktion auf Korrekturimpulse und Dec-Spiel
coach-step-trials = Testläufe
    .tooltip = Guidet mit alternativen Einstellungen und vergleicht den RMS
coach-step-report = Bericht
coach-step-live = Live
coach-state-pending = Wartet
coach-state-running = Läuft
coach-state-settling = Stabilisierung
coach-state-done = Fertig
coach-state-skipped = Übersprungen
coach-state-failed = Fehlgeschlagen
coach-phase-learning = Lernt
coach-phase-adapted = Angepasst
coach-phase-off = Aus
coach-phase-ready = Bereit
coach-phase-predicting = Sagt voraus
coach-phase-negligible = Vernachlässigbar
coach-direction-north = Nord
coach-direction-south = Süd
coach-direction-both = Beide
coach-grade-excellent = hervorragend
coach-grade-good = gut
coach-grade-fair = ordentlich
coach-grade-poor = schwach
coach-grade-unknown = unbekannt
coach-trial-current = Aktuelle Einstellungen
coach-trial-suggestion = Vorschlag
coach-trial-variant = Variante
coach-trial-exposure = Kürzere Belichtung
coach-trial-current-repeat = Aktuelle Einstellungen erneut

## Session state and messages.

coach-status-running = Läuft: { $step }, { $percent } % ({ $elapsed } von etwa { $total })
coach-status-starting = startet
coach-status-complete = Abgeschlossen
coach-status-cancelled = Abgebrochen
coach-status-failed = Fehlgeschlagen: { $reason }
coach-status-unknown-reason = unbekannter Grund
coach-status-none = Noch keine Sitzung
coach-not-started = Der Coach wurde nicht gestartet: { $reason }
coach-refused = abgelehnt
coach-started = Coach-Sitzung gestartet.
coach-applied =
    { $count ->
        [one] 1 Vorschlag übernommen und die Einstellungen im Profil gespeichert.
       *[other] { $count } Vorschläge übernommen und die Einstellungen im Profil gespeichert.
    }
coach-forgotten = Periodischer Fehler verworfen; das Lernen beginnt von vorn.

## View.

coach-title = Guiding-Coach
coach-intro = Teste Kamera und Montierung, um Empfehlungen fürs Guiding zu erhalten. Starte, wenn der Guider nicht guidet.
coach-connect-daemon = Verbinde dich mit Ferrosky, um den Guiding-Coach zu nutzen.
coach-session-running = Sitzung läuft
coach-session-new = Neue Sitzung
coach-skip-step = Schritt überspringen
coach-cancel-session = Sitzung abbrechen
    .tooltip = Stoppt den Coach und stellt die vorübergehend geänderten Einstellungen wieder her
coach-options = Optionen
coach-frames-per-combination = Bilder pro Kamerakombination
coach-drift-measurement = Driftmessung
coach-trial-time = Guiding-Dauer pro Testlauf
coach-repeat-baseline = Nach den Testläufen erneut mit den aktuellen Einstellungen guiden
coach-exposure-trial = Auch kürzere Belichtungen testen (ab 1,5 s Belichtungszeit)
coach-allow-calibration = Kalibrieren, wenn ein Schritt es erfordert
coach-start = Coach starten
coach-choose-step = Wähle mindestens einen Schritt.
coach-findings = Ergebnisse
coach-apply-selected =
    { $count ->
        [0] Auswahl übernehmen
       *[other] Auswahl übernehmen ({ $count })
    }
coach-apply-selected-hint = Ändert die Guiding-Einstellungen und speichert sie im Profil
coach-select-all = Alle auswählen
coach-clear-selection = Auswahl aufheben
coach-applied-tag = übernommen
coach-setting-change = { $name }: von { $old } auf { $value }
coach-live-hints = Live-Hinweise
coach-no-hints = Derzeit keine Guiding-Hinweise.
coach-dismiss = Ausblenden
coach-algorithms = Guiding-Algorithmen
coach-loading-algorithms = Guiding-Algorithmen werden geladen...
coach-no-learning = Der Guider verwendet keinen lernenden Algorithmus.
coach-drift-measuring = wird gemessen
coach-dec-drift =
    Dec-Drift: { $direction } { $drift }{ $valve ->
        [open] {" "}(Sicherheitsventil offen)
       *[closed] {""}
    }
coach-dec-backlash =
    Dec-Spiel: { $full } ms bei voller Umkehr, { $reversals ->
        [one] 1 Umkehr
       *[other] { $reversals } Umkehrungen
    }, letzte Kompensation { $last } ms
coach-algorithm-stats =
    Seeing { $seeing } arcsec, Wanderung { $wander } arcsec, Drift { $drift } arcsec/min, { $frames ->
        [one] 1 Bild
       *[other] { $frames } Bilder
    }
coach-periodic-error-phase = Periodischer Fehler: { $phase }
coach-periodic-error-curve = Periode { $period } s, Amplitude { $amplitude } arcsec
coach-stable = stabil
coach-forget-confirm = Gelernten periodischen Fehler verwerfen?
coach-forget = Verwerfen
coach-keep = Behalten
coach-forget-periodic-error = Periodischen Fehler verwerfen
coach-forget-periodic-error-hint = Verwirft die gelernte Kurve; Predictive lernt neu
coach-nothing-learned = Noch nichts gelernt
coach-no-periodic-error-model = Kein Modell eines periodischen Fehlers zum Verwerfen vorhanden
coach-history = Verlauf
coach-loading-reports = Coach-Berichte werden geladen...
coach-no-reports = Noch keine Coach-Berichte.
coach-no-profile = kein Profil
coach-report-title = { $time }, { $profile }, Bewertung { $grade }
coach-report-title-rms = { $time }, { $profile }, Bewertung { $grade }, RMS { $rms } arcsec
coach-guided-rms = RMS mit Guiding
coach-seeing = Seeing
coach-mount = Montierung
coach-backlash = Dec-Spiel
coach-polar-error = Einnordungsfehler
coach-periodic-error = Periodischer Fehler
coach-report-steps = Schritte: { $steps }
coach-trial-line = { $kind }, { $state }, RMS { $rms } arcsec
coach-trial-line-best = Bester Testlauf, { $kind }, { $state }, RMS { $rms } arcsec

## Coach findings and session messages by daemon code (coach/texts.rs).

coach-finding-coach-busy = Es läuft schon eine andere Coach-Sitzung oder der Guider ist beschäftigt.
coach-finding-coach-notConnected = Die Guidekamera ist nicht verbunden.
coach-finding-coach-nearPole = Die Montierung zeigt auf Dec { $declinationDeg }°, zu nah am Pol: Dort bewegen Korrekturimpulse in RA den Stern kaum, Kalibrierung und RA-Ergebnisse würden scheitern. Schwenke zuerst auf eine Deklination innerhalb von ±{ $maxDeclinationDeg }°, am besten nahe am Himmelsäquator.
coach-finding-coach-noStar = Kein brauchbarer Leitstern gefunden.
coach-finding-coach-noCalibration = Dieser Schritt braucht eine Kalibrierung, Kalibrieren war aber nicht erlaubt.
coach-finding-coach-calibrationFailed = Die Kalibrierung ist fehlgeschlagen. Schritte, die sie brauchen, wurden übersprungen.
coach-finding-coach-starLost = Der Leitstern ging während der Messung verloren.
coach-finding-coach-noPulseOutput = Kein Guiding-Ausgang verbunden (Impulsguiding der Montierung).
coach-finding-coach-interrupted = Die Sitzung wurde unterbrochen ({ $reason }).
coach-finding-coach-cameraError = Die Guidekamera ist beim Kameratest ausgefallen.
coach-finding-coach-internal = Interner Fehler im Guiding-Coach.
coach-finding-camera-recommendation = Beste Kameraeinstellung: { $exposureSeconds } s bei Gain { $gain } (Zittern des Sternschwerpunkts { $jitterArcsec }″, SNR { $snr }, Sterne: { $stars }).
coach-finding-camera-good = Die aktuellen Kameraeinstellungen sind im Rahmen des Rauschens so gut wie alle gemessenen (SNR { $snr }, Zittern { $jitterArcsec }″).
coach-finding-camera-noFeasible = Keine Kombination aus Belichtungszeit und Gain ergab einen ungesättigten Stern mit SNR von mindestens 15 ({ $reason }).
coach-finding-camera-snrLow = Das SNR des Sterns ist niedrig ({ $snr }): Das Rauschen der Sternposition bringt etwa { $noiseArcsec }″ RMS zusätzlich. Belichte länger, erhöhe den Gain, nutze Darks oder fokussiere.
coach-finding-camera-saturated = Mit den aktuellen Einstellungen ({ $exposureSeconds } s, Gain { $gain }) ist der Leitstern gesättigt. Verringere Gain oder Belichtungszeit.
coach-finding-camera-defocused = Die Leitsterne sind groß (HFD { $hfdPx } px, { $hfdArcsec }″): Fokussiere die Guidekamera.
coach-finding-camera-fewStars = Nur { $stars } brauchbare Sterne: Mit so wenigen lässt sich das Seeing nicht herausmitteln.
coach-finding-camera-noDarks = Keine Dunkelbilder vorhanden: Hotpixel können für Sterne gehalten werden. Nimm Dunkelbilder für die Guidekamera auf.
coach-finding-drift-seeing = Das Seeing (schnelle Sternbewegung) liegt bei { $rmsArcsec }″ RMS ({ $level }). Besser kann das Guiding nicht werden.
coach-finding-drift-minMove = Vorschlag für die Mindestbewegung passend zum Seeing: RA { $raPx } px, Dec { $decPx } px.
coach-finding-drift-periodicError-learned = Periodischer Fehler in RA ±{ $amplitudeArcsec }″ mit einer Periode von { $periodSeconds } s{ $teeth }, gelernt vom Predictive-Guiding{ $predicting }; maximale Rate { $maxRateArcsecPerSec }″/s.
coach-finding-drift-periodicError-teeth = ({ $wormTeeth } Zähne)
coach-finding-drift-periodicError-predicting = , das ihn vorab korrigiert
coach-finding-drift-periodicError-period = Periodischer Fehler in RA ±{ $amplitudeArcsec }″ mit einer Periode von { $periodSeconds } s, maximale Rate { $maxRateArcsecPerSec }″/s.
coach-finding-drift-periodicError-noPeriod = Periodischer Fehler in RA etwa ±{ $amplitudeArcsec }″ (Periode länger als die Messung), maximale Rate { $maxRateArcsecPerSec }″/s.
coach-finding-drift-exposureLimit = Längste Belichtung, bevor die RA-Drift das Seeing übersteigt: { $seconds } s (aktuell { $currentSeconds } s).
coach-finding-drift-polarAlignment = Einnordungsfehler etwa { $arcmin }′ (Dec-Drift { $driftArcsecPerMin }″/min).
coach-finding-drift-wind = { $gustPercent } % der Bilder zeigen plötzliche Sprünge (Wind, Erschütterungen).
coach-finding-drift-decGuideMode = Dec driftet gleichmäßig ({ $driftArcsecPerMin }″/min) und das Spiel ist groß ({ $backlashMs } ms): Korrigiere Dec nur in eine Richtung, der Drift folgend (Dec-Modus { $mode }).
coach-finding-response-decBacklash-soft = Das Dec-Spiel hängt von der vorherigen Bewegung ab (etwa { $ms } ms nach kleinen Korrekturen, { $largeMoveMs } ms nach einer langen Bewegung): Das Spielmodell verfolgt die Lage des Getriebes im Spiel und gleicht den Rest aus.
coach-finding-response-decBacklash-large = Das Dec-Spiel ist groß (etwa { $ms } ms bei Richtungswechseln im Guiding, { $largeMoveMs } ms nach einer langen Bewegung): Das Spielmodell verfolgt die Lage des Getriebes im Spiel und gleicht den Rest aus.
coach-finding-response-decBacklash-needsPredictive = Dec-Spiel bei Richtungswechseln im Guiding etwa { $ms } ms ({ $arcsec }″), nach einer langen Bewegung { $largeMoveMs } ms. Das Spielmodell würde dazu passen, braucht aber das Verfahren Predictive für Dec.
coach-finding-response-decBacklash-plain = Dec-Spiel bei Richtungswechseln im Guiding etwa { $ms } ms ({ $arcsec }″), nach einer langen Bewegung { $largeMoveMs } ms.
coach-finding-response-minPulse = { $axis }-Impulse unter { $ms } ms bewegen die Montierung kaum (Haftreibung).
coach-finding-response-asymmetry = { $axis } bewegt sich unsymmetrisch (Verhältnis { $ratio }).
coach-finding-response-rateMismatch = { $axis } bewegt sich mit dem { $ratio }-Fachen der kalibrierten Rate. Kalibriere neu.
coach-finding-response-good = Die Montierung reagiert sauber auf Korrekturimpulse.
coach-finding-trials-winner = Testlauf { $id } war am besten: { $rmsArcsec }″ statt { $baselineRmsArcsec }″ ({ $improvementPercent } % besser).
coach-finding-trials-noImprovement = Die aktuellen Einstellungen waren am besten ({ $rmsArcsec }″).
coach-finding-trials-nothingToTry = Keine Einstellung lohnt einen Testlauf. Mit den aktuellen lag das Guiding bei { $rmsArcsec }″.
coach-finding-trials-conditionsChanged = Die Bedingungen haben sich während der Testläufe geändert (Ausgangswert um { $changePercent } % abweichend). Der Vergleich ist unzuverlässig.
coach-finding-report-seeingLimited = Das Seeing ({ $seeingArcsec }″) bestimmt den RMS mit Guiding ({ $guidedArcsec }″): Die Einstellungen passen.
coach-finding-report-mountLimited = Die Montierung trägt { $mountArcsec }″ von { $guidedArcsec }″ mit Guiding bei: Sieh dir die Befunde zur Montierung an.
coach-finding-report-noImagingScale = Gib Pixelgröße der Aufnahmekamera und Brennweite des Teleskops an, um eine Bewertung bezogen auf den Abbildungsmaßstab zu erhalten.
coach-finding-hint-raOscillation = RA überkorrigiert (Schwingungsindex { $index }): Verringere die Aggressivität in RA.
coach-finding-hint-raSluggish = RA korrigiert zu wenig (Schwingungsindex { $index }, RMS in RA { $rmsRaArcsec }″): Erhöhe die Aggressivität in RA.
coach-finding-hint-pulseLimited = { $percent } % der { $axis }-Impulse erreichen die maximale Impulsdauer.
coach-finding-hint-lowSnr = Das SNR des Leitsterns ist auf { $snr } gefallen (Wolken, Tau?).
coach-finding-hint-decDrift = Die Dec-Korrekturen gehen nur in eine Richtung (Drift { $driftArcsecPerMin }″/min, Einnordungsfehler etwa { $arcmin }′).
coach-finding-hint-seeingBound = Der Guiding-RMS ({ $rmsArcsec }″) liegt nahe an der Grenze durch das Seeing: Es gibt nichts zu verstellen.
coach-finding-hint-longExposure = Die Belichtung von { $exposureSeconds } s ist lang: Probiere { $suggestedSeconds } s, viele Montierungen guiden mit kürzeren Belichtungen besser.

## Words the daemon sends as parameters.

coach-value-level-good = gut
coach-value-level-average = mittel
coach-value-level-poor = schlecht
coach-value-axis-Ra = RA
coach-value-axis-Dec = Dec
coach-value-mode-Drift = Drift
coach-value-mode-Auto = Auto
coach-value-mode-North = Nord
coach-value-mode-South = Süd
coach-value-mode-Off = Aus
coach-value-reason-guiding = Guiding gestartet
coach-value-reason-dither = Dithering
coach-value-reason-stopped = gestoppt
coach-value-reason-slew = Schwenk
coach-value-reason-trackingOff = Nachführung aus
coach-value-reason-disconnect = Gerät getrennt
coach-value-reason-error = Fehler
coach-value-reason-saturated = gesättigt
coach-value-reason-lowSnr = SNR zu niedrig
coach-value-reason-noStar = kein Stern
coach-detail-calibrating = Kalibrierung läuft
coach-detail-camera = Einstellung { $index } von { $total }: { $exposureSeconds } s, { $gain }
coach-detail-drift = Drift wird gemessen
coach-detail-backlash = Dec-Spiel wird gemessen
coach-detail-pulses = Impulse von { $ms } ms nach { $direction }
coach-detail-pulses-any = Korrekturimpulse
coach-detail-trial-settling = Testlauf { $id } stabilisiert sich
coach-detail-trial-running = Testlauf { $id } läuft
coach-detail-gain = Gain { $gain }
coach-detail-gain-default = Gain der Kamera
coach-value-direction-North = Nord
coach-value-direction-South = Süd
coach-value-direction-East = Ost
coach-value-direction-West = West
