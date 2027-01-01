# Hands-on: deine erste Nacht mit Ferrosky

[English](HANDSON.md)

Diese Anleitung führt dich von der Installation bis zur fertigen Sequenz. Du kannst alles am Schreibtisch mit simulierten
Geräten ausprobieren und später am Teleskop genauso machen. Die Bilder sind mit dem Simulator entstanden.

**Inhalt:** [Installieren](#1-installieren) · [Erster Start](#2-erster-start) · [Üben mit dem Simulator](#3-üben-mit-dem-simulator) ·
[Standort](#4-standort-und-teleskop) · [Geräte](#5-geräte-verbinden) · [Plate Solving](#6-plate-solving) ·
[Polachse](#7-polachse-ausrichten) · [Fokus](#8-fokussieren) · [Ziel](#9-ein-ziel-wählen) · [Guiding](#10-guiding) ·
[Aufnehmen](#11-aufnehmen) · [Sequenz](#12-eine-sequenz-laufen-lassen) · [Nachtplan](#13-nachtplan) · [Flats](#14-flats) ·
[Handy und Browser](#15-handy-tablet-und-browser) · [Ende](#16-die-nacht-beenden) · [Mehrere Kameras](#17-mehrere-kameras-an-einer-montierung) · [Probleme](#19-wenn-etwas-nicht-klappt)

## Zwei Dinge vorab

- **STOPP** oben rechts ist immer da. Es hält alles an, was sich bewegt oder belichtet. Auf der Tastatur: `Umschalt+Esc`.
- **Rotlicht** daneben macht den ganzen Bildschirm rot und dunkel. Auf der Tastatur: `Strg+Umschalt+N`.

![Die Oberfläche im Rotlicht](images/handson/gui-night-de.webp)

## 1. Installieren

Lade die Datei für deinen Rechner von der [Release-Seite](https://github.com/acocalypso/ferrosky/releases):

| Rechner | Datei |
|---|---|
| Windows 10 oder 11 | `Ferrosky-<Version>-x64.msi` |
| Debian, Ubuntu, Raspberry Pi OS | `ferrosky_<Version>_<amd64 oder arm64>.deb`, mit Desktop auch `ferrosky-gui_...deb` |
| Arch Linux, CachyOS | `ferrosky-<Version>-1-x86_64.pkg.tar.zst`, mit Desktop auch `ferrosky-gui-...` |
| Anderer Linux-Desktop | `Ferrosky-<Version>-<x86_64 oder aarch64>.AppImage` |
| Android-Handy oder -Tablet | `Ferrosky-<Version>.apk` |

Windows warnt dich möglicherweise, weil das Projekt kein bezahltes Zertifikat hat: Wähle **Weitere Informationen**, dann **Trotzdem
ausführen**. Die Schritte für jedes System stehen in
[Ferrosky installieren](INSTALL.de.md), für den Raspberry Pi von Anfang an in [Ferrosky auf dem Raspberry Pi](RASPBERRY-PI.de.md).

Dein Rechner braucht die Treiber deiner Geräte: unter Windows die ASCOM Platform mit den ASCOM-Treibern oder die Treiber des
Kameraherstellers, unter Linux INDI oder die Bibliotheken der Hersteller ([Details](SDK.md), englisch). Was installiert ist,
findet Ferrosky selbst, Alpaca-Geräte auch im Netzwerk.

## 2. Erster Start

**Mit Bildschirm:** Öffne Ferrosky und wähle **Mit diesem Rechner verbinden**. Ferrosky startet von selbst im Hintergrund.

**Ohne Bildschirm** (kleiner Rechner am Teleskop): Führe dort einmal `sudo ferrosky setup` aus. Es fragt, wer sich verbinden
darf, und zeigt die Adresse und einen QR-Code. Danach wählst du in Ferrosky auf deinem Laptop **Computer mit Ferrosky suchen und
anmelden**.

Das erste Gerät, das sich über das Netzwerk verbindet, legt das **Zugriffspasswort** fest (mindestens 8 Zeichen). Jedes weitere
Gerät meldet sich damit an. Wenn du es vergisst, setzt du mit `ferrosky password` auf dem Rechner mit Ferrosky ein neues.

**Heute Nacht** ist die Startseite. **Erste Schritte** zeigt, was noch fehlt. Rechts siehst du, wie lange es dunkel bleibt und
was gut steht.

![Heute Nacht mit den ersten Schritten](images/handson/gui-tonight-de.webp)

## 3. Üben mit dem Simulator

Zum Kennenlernen brauchst du kein Teleskop:

1. Öffne **Ausrüstung** und klappe **Ohne Teleskop üben** auf.
2. Wähle **Mit Simulatoren üben**. Ferrosky startet kurz neu.
3. Wähle **Alles verbinden**.

Zentrieren und die Polausrichtung funktionieren damit auch. **Üben beenden** an derselben Stelle nimmt die simulierten Geräte wieder
heraus. Das geht im Browser und in der App. Im Desktop-Programm steht der
Schalter unter **Rig > Weiteres Gerät hinzufügen**.

## 4. Standort und Teleskop

1. **Einstellungen > Standort und Zeit:** Trage Breite, Länge und Höhe ein. Ein Handy im Browser kann seine eigene Position
   senden.
2. **Einstellungen > Teleskop:** Trage die Brennweite samt Reducer und die Öffnung ein.

Ferrosky braucht beides für Dunkelheit, Höhen, Plate Solving und die Größe des Bildfelds im Atlas. Jede Änderung wird sofort
gespeichert.

## 5. Geräte verbinden

Öffne **Ausrüstung**. Links stehen deine Geräte, rechts die Seite des gewählten Geräts.

1. Wähle **Weiteres Gerät hinzufügen**, dann die Art und dein Gerät. **Neu suchen** sucht noch einmal.
2. **Alles verbinden** verbindet alle Geräte. Klappt eines nicht, steht der Grund in seiner Zeile.
3. Neben den aktuellen Werten eines Geräts stehen seine Einstellungen, zum Beispiel Gain und Auslesemodus der Kamera.

![Die Kamera in der Ausrüstung](images/handson/gui-rig-de.webp)

**Prüfe die Montierung:** Drücke kurz einen Pfeil im Steuerkreuz. Bewegt sie sich falsch herum, schalte in ihren Einstellungen
**Ost und West im Steuerkreuz tauschen** ein, oder das Gleiche für Nord und Süd.

**Ein Gerät taucht nicht auf?** Öffne an derselben Stelle **Gerät wird nicht gefunden? INDI- und Alpaca-Server**. Dort siehst du die
Geräte am USB, ob ein Treiber für sie installiert ist und sonst, was du installieren musst.

Einen Alpaca-Server, den Ferrosky nicht selbst findet, zum Beispiel in einem anderen Teil des Netzwerks, trägst du in der Desktop-App auf
der Seite des Geräts ein und im Browser in der Geräteliste unter **Ändern**: **Nicht gefunden? Alpaca-Adresse eingeben**, zum Beispiel
`192.168.1.20:11111`. Ferrosky sucht danach sofort neu.

Unter Linux laufen viele Montierungen und Zubehörteile über **INDI**:

1. `sudo ferrosky setup` installiert den INDI-Server und die Treiber, die du auswählst. Ohne das zeigt Ferrosky den Befehl dafür. Wähle
   danach **Erneut suchen**.
2. Lass **Von Ferrosky gestartet** stehen. Vorschläge für deine USB-Geräte stehen oben. Für alle anderen gib das Modell ein, zum
   Beispiel `GEM28`, und wähle **Hinzufügen**. Treiber anderer Hersteller (INDI 3rd party) erscheinen, sobald ihr Paket installiert ist.
3. **Speichern und starten**, dann oben das Gerät wählen. Findet ein Treiber sein Gerät nicht, wähle den seriellen Anschluss selbst.

Läuft schon ein INDI-Server, etwa von Ekos, dann wähle **Läuft bereits**.

Ein **Profil** merkt sich Geräte und Einstellungen eines Aufbaus. Hast du mehrere Teleskope, lege unter **Profile verwalten** für jedes ein
eigenes an.

## 6. Plate Solving

Plate Solving erkennt an den Sternen, wohin das Teleskop zeigt. Ferrosky braucht es zum Zentrieren und für die Polausrichtung.

Öffne **Einstellungen > Plate Solving**. Das eingebaute Skyshot braucht einen Sternkatalog, der einmal geladen wird (vollständig
838 MB, nur für nicht kommerzielle Nutzung). Wähle **Einrichten**. Sind ASTAP oder Arcsec installiert, kann Ferrosky auch sie
benutzen ([Details](PLATE-SOLVERS.md), englisch).

## 7. Polachse ausrichten

1. Richte das Teleskop auf ein freies Stück Himmel und öffne **Polachse**.
2. Wähle **Ausrichtung starten**. Ferrosky nimmt an mehreren Stellen Bilder auf und dreht die Montierung dazwischen.
3. Drehe die Schrauben der Montierung wie angezeigt. In der Mitte des Zielkreises liegt der Himmelspol, der grüne Ring ist die
   Toleranz. Nach jeder Aufnahme kommt ein Punkt dazu, er soll in den grünen Ring wandern.
4. Liegt der Fehler in der Toleranz, geht es mit **Weiter zum Fokus** weiter.

![Polausrichtung mit Richtung und Umdrehungen](images/handson/gui-polar-de.webp)

## 8. Fokussieren

1. Öffne **Fokus** und stelle die Sterne mit **Hinein** und **Heraus** grob scharf.
2. Wähle **Autofokus starten**. Ferrosky misst die Sterne an mehreren Positionen und fährt zur besten.

Eine gute Kurve sieht aus wie ein V oder ein U mit dem tiefsten Punkt in der Mitte. Fällt oder steigt sie nur, beginne näher am
Fokus oder erhöhe die Schrittweite unter **Autofokus-Einstellungen bearbeiten**.

![Autofokus mit Kurve und Sternbildern](images/handson/gui-focus-de.webp)

## 9. Ein Ziel wählen

**Ziele** durchsucht den Katalog: Gib einen Namen wie `M 42` ein. Du siehst den Höhenverlauf in der Nacht und den Abstand zum Mond.

![Ein Ziel mit seinem Verlauf](images/handson/gui-targets-de.webp)

**Atlas** zeigt den Himmel als Karte. Klicke ein Objekt an, öffne **Bildausschnitt** und drehe das Kamerafeld, wie du dein Bild
haben willst.

![Der Atlas](images/handson/gui-atlas-de.webp)

**Anfahren und zentrieren** fährt das Teleskop dorthin, nimmt ein Bild auf, bestimmt die Position und korrigiert, bis das Ziel in der Mitte
steht. **Zur Sequenz** merkt das Ziel für die Nacht vor.

## 10. Guiding

1. Wähle unter **Einstellungen > Guiding** den eingebauten Guider mit deiner Guidekamera oder PHD2.
2. Öffne **Guiding** und wähle **Guiding starten**. Ferrosky sucht die Leitsterne aus und kalibriert beim ersten Mal von selbst.
3. Achte auf **RMS gesamt**. Als Faustregel sollte der Wert kleiner bleiben als ein Pixel deiner Hauptkamera am Himmel.

Der **Coach** vermisst deine Montierung und schlägt Einstellungen vor.

![Guiding live](images/handson/gui-guiding-de.webp)

## 11. Aufnehmen

Öffne **Aufnahme**, stelle Belichtung und Anzahl ein und wähle **Aufnehmen**. Eine gekühlte Kamera sollte vorher ihre Zieltemperatur
erreichen: **Auf Zieltemperatur kühlen**.

![Aufnahme](images/handson/gui-capture-de.webp)

Die Bilder liegen in `Dokumente\Ferrosky\<Instanz>`. Ordner und Dateinamen änderst du unter **Einstellungen > Bilder speichern**.
**Verlauf der Nacht** zeigt, wie sich Schärfe, Hintergrund und Guiding entwickeln, **Verkippung** vergleicht die Bildecken.

## 12. Eine Sequenz laufen lassen

Eine Sequenz erledigt alles nacheinander: verbinden, kühlen, anfahren, fokussieren, guiden, belichten, am Meridian umschlagen, parken.

1. Öffne **Sequenz** und wähle **Vorlagen** oder **Ziel hinzufügen**. Du bekommst eine vollständige Sequenz, die du nur anpasst.
2. Klicke einen Schritt an und ändere ihn rechts, zum Beispiel Belichtung, Anzahl und Filter.
3. Wähle **Starten**. Fehlt etwas, sagt der Schritt, was.

![Eine Sequenz mit einem Ziel](images/handson/gui-sequence-de.webp)

Du darfst das Fenster schließen: Die Sequenz läuft im Hintergrund weiter. Nach einem Absturz oder Stromausfall bietet Ferrosky an,
sie fortzusetzen.

## 13. Nachtplan

Für mehrere Ziele in einer Nacht öffnest du **Sequenz > Nachtplan**. Ferrosky entscheidet nach Höhe, Mond, Priorität und Fortschritt,
was wann belichtet wird. **Beispielplan laden** legt vier Ziele an, die zu deinem Standort passen, gut zum Ausprobieren.

Das Diagramm zeigt, wie hoch jedes Objekt steht (dick, während es aufgenommen wird), den Mond als gestrichelte Linie und die dunklen
Stunden. Darunter steht jede Aufnahmezeit in einer Zeile. **Nachtplan laden** (Desktop-App: **In den Sequenzer laden**) macht aus der
Nacht eine Sequenz, die du prüfst und startest. **Löschen** an einem Projekt entfernt es samt Fortschritt; Bilder und gespeicherte
Pläne bleiben.

![Der Nachtplan im Browser](images/handson/web-night-plan-de.webp)

## 14. Flats

Öffne **Flats**, wähle **Alle Filter hinzufügen** und dann **Flats starten**. Ferrosky findet die Belichtungszeit für jeden Filter selbst,
mit einem Flatpanel oder am Dämmerungshimmel.

## 15. Handy, Tablet und Browser

1. Öffne **Einstellungen > Handy und Web** und wähle **Webserver einschalten**.
2. Schalte **Andere Geräte im Netzwerk zulassen** ein. Fragt Windows nach, erlaube nur private Netzwerke.
3. Scanne den QR-Code mit dem Handy und melde dich mit dem Zugriffspasswort an.

| Anmelden | Am Teleskop | Aufnehmen |
|---|---|---|
| ![Passwort festlegen](images/handson/web-setup-de.webp) | ![Startseite am Handy](images/handson/web-phone-home-de.webp) | ![Aufnahme am Handy](images/handson/web-phone-capture-de.webp) |

Der Browser kann, was die Desktop-App kann, mit denselben Seiten und Einstellungen:

![Die Ausrüstung im Browser](images/handson/web-equipment-de.webp)

![Eine laufende Sequenz im Browser](images/handson/web-sequence-running-de.webp)

**Android:** Installiere die APK-Datei. Android fragt einmal, ob dein Browser oder Dateimanager Apps installieren darf. Die App sucht
Ferrosky selbst im Netzwerk. Handy und Ferrosky müssen dafür im selben WLAN sein. **iPhone:** Nimm vorerst den Browser.

Die Verbindung in deinem Netzwerk ist nicht verschlüsselt. Nutze sie nur in einem Netzwerk, dem du vertraust, und nie direkt aus dem
Internet ([Details](WEB.md), englisch).

## 16. Die Nacht beenden

**Sitzung beenden** auf den Seiten Heute Nacht und Ausrüstung bietet an, die Kamera aufzuwärmen, die Montierung zu parken und alles zu
trennen. Wärme eine gekühlte Kamera langsam auf, bevor du ihr den Strom nimmst.

Endet eine Sequenz, schreibt Ferrosky den Bericht der Nacht. Öffne **Sequenz > Nachtberichte**. Dort steht

- wofür die Zeit gebraucht wurde: Belichtung, Autofokus, Zentrieren, Warten, Wolken,
- jedes Ziel mit seinem schärfsten Bild, seiner Höhe und der Belichtung je Filter, für diese Nacht und für alle Nächte,
- HFR, Sterne, Hintergrund und Guiding im Verlauf der Nacht,
- unter **Bilder zum Prüfen**, welche Bilder deutlich unschärfer sind oder viel weniger Sterne haben als die anderen. Sieh sie dir vor dem
  Stacken an.

**Als Seite speichern** schreibt eine HTML-Datei, die sich in jedem Browser öffnet. Ferrosky legt sie auch im Ordner `Reports` deines
Bildordners ab. Unter **Einstellungen > Benachrichtigungen** wählst du die Sprache und fügst einen Kanal hinzu, zum Beispiel E-Mail. Dann
kommt der Bericht morgens mit der Seite als Anhang zu dir.

## 17. Mehrere Kameras an einer Montierung

Jede Kamera bekommt eine eigene Instanz von Ferrosky, mit eigenem Filterrad, Fokussierer und eigener Sequenz. Eine Gruppe
stimmt die Instanzen ab, damit kein Dither in eine laufende Belichtung fällt.

1. Öffne **Einstellungen > Instanzen und Gruppe**, im Browser und in der Handy-App **System > Instanzen und Gruppe**.
2. Gib einen Namen ein, zum Beispiel `kamera-2`, und wähle **Anlegen und starten**. Wiederhole das für jede weitere Kamera.
3. Wähle unter **Gruppe** den Leader. Das ist die Instanz, die Montierung und Guiding hat. Schalte die anderen ein.
4. Stelle die längste Wartezeit mindestens so lang ein wie deine längste Belichtung und wähle **Gruppe einrichten**. Die Instanzen
   starten neu. Die Montierung der anderen Instanzen ist danach die des Leaders.
5. Mit **Öffnen** wechselst du zu einer Instanz. Verbinde dort ihre Kamera, ihr Filterrad und ihren Fokussierer.

![Instanzen und Gruppe](images/handson/web-instances-de.webp)

Läuft eine Kamera an einem anderen Rechner, richte die Gruppe zuerst beim Leader ein. Erstelle dort unter **Anderen Rechner
einladen** einen Code und füge ihn am anderen Rechner auf derselben Seite ein. Beide Rechner müssen im selben Netzwerk sein und
Verbindungen aus dem Netzwerk annehmen (Abschnitt 15).

## 18. Ferrosky aktuell halten

Einmal am Tag sucht Ferrosky nach einer neuen Version und meldet sie auf der Startseite. Installiert wird erst, wenn du es
bestätigst.

- **Desktop-App:** **Einstellungen > Aktualisierung**. **Browser und Handy-App:** **System > Aktualisierung**. Mit **Jetzt prüfen** suchst du sofort.
- **Stabil** bietet nur fertige Versionen an, **Beta** auch Vorabversionen. Vor Version 1.0 gibt es nur Vorabversionen, bleib
  also bei **Beta**.
- Die Handy-App hat auf derselben Seite eine eigene Version. Aktualisiere sie auch. Schon vor dem Verbinden bietet sie dir
  das Update an.
- Solange etwas läuft, zum Beispiel eine Belichtung oder eine Sequenz, wartet die Aktualisierung. Die Seite nennt den Grund.

Bilder, Profile und Einstellungen bleiben erhalten. Wie welche Installation aktualisiert wird, steht unter
[Updates](UPDATES.md) (englisch).

## 19. Wenn etwas nicht klappt

| Problem | Versuche das |
|---|---|
| Ein Gerät fehlt in der Liste | Findet es das Programm des Herstellers? Schließe dieses Programm und wähle **Neu suchen**. Die meisten Geräte bedienen nur ein Programm. |
| Ein Knopf ist grau | Die Zeile daneben oder darunter nennt den Grund. |
| Plate Solving findet nichts | Prüfe die Brennweite, stelle scharf, belichte länger. Ist der Sternkatalog installiert? |
| Zentrieren endet neben dem Ziel | Prüfe Zeit und Standort, schalte **Montierung beim Zentrieren synchronisieren** ein. |
| Autofokus findet keine Kurve | Stelle zuerst von Hand grob scharf, belichte länger oder nimm eine größere Schrittweite. |
| Das Handy findet Ferrosky nicht | Selbes WLAN? Ist der Webserver an und sind andere Geräte zugelassen? Ein Gast-WLAN trennt Geräte oft voneinander. Sonst gib die Adresse ein, die unter **Handy und Web** steht. |
| Passwort vergessen | `ferrosky password` auf dem Rechner mit Ferrosky. |
| Eine Aktualisierung schlägt fehl | Starte sie noch einmal. Die vorhandene Version läuft weiter. |

**Ein Problem melden:** Wähle **Einstellungen > Hilfe > Diagnosepaket erstellen**, im Browser **System > Problem melden**. Die Datei
enthält alles, was in den letzten Tagen passiert ist, von den Geräten bis zur Sequenz. Öffne dann ein
[Issue](https://github.com/acocalypso/ferrosky/issues), gern auf Deutsch. Sieh dir die Datei an, bevor du sie anhängst, denn ein Issue ist öffentlich.
Schreib, was du getan hast, was du erwartet hast und was passiert ist, dazu System, Version und Gerät.

Ferrosky ist in aktiver Entwicklung, und nicht jedes Gerät können wir selbst testen. Bleib in den ersten Nächten beim Teleskop und
probiere Schwenks und den Meridianflip zuerst bei Tageslicht mit abgedecktem Teleskop aus.
