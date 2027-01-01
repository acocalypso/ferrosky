# Ferrosky installieren

[English version](INSTALL.md)

Ferrosky gibt es als **Vorabversion** für Tester auf der [Seite mit den Downloads](https://github.com/acocalypso/ferrosky/releases).
Lade es nur von dort. Die oberste Version ist die neueste.

Für einen Raspberry Pi am Teleskop gibt es eine eigene Anleitung, die ganz vorn anfängt:
[Ferrosky auf dem Raspberry Pi](RASPBERRY-PI.de.md).

## Welche Datei

| Dein Rechner | Datei |
|---|---|
| Windows 10 oder 11, 64 Bit | `Ferrosky-<Version>-x64.msi` |
| Mac mit Apple-Prozessor (M1 oder neuer) | `Ferrosky-<Version>-arm64.dmg` |
| Mac mit Intel-Prozessor | `Ferrosky-<Version>-x86_64.dmg` |
| Debian, Ubuntu, Raspberry Pi OS, ohne Bildschirm | `ferrosky_<Version>_<amd64 oder arm64>.deb` |
| Dasselbe mit Desktop | zusätzlich `ferrosky-gui_<Version>_<amd64 oder arm64>.deb` |
| Arch Linux, CachyOS | `ferrosky-<Version>-1-x86_64.pkg.tar.zst`, mit Desktop zusätzlich `ferrosky-gui-...` |
| Anderer Linux-Desktop | `Ferrosky-<Version>-<x86_64 oder aarch64>.AppImage` |
| Android-Handy oder -Tablet | `Ferrosky-<Version>.apk` |

`amd64` und `x86_64` stehen für normale PCs mit Intel oder AMD, `arm64` und `aarch64` für den Raspberry Pi. Eine Datei für den Mac ist
nicht bei jeder Version dabei. iPad und iPhone brauchen keine Datei, sie bedienen Ferrosky im Browser.

## Windows

1. Öffne die MSI-Datei.
2. Windows meldet vielleicht **„Der Computer wurde durch Windows geschützt“**. Das sagt es bei jedem Programm ohne bezahltes Zertifikat, das
   noch wenige geladen haben. Wähle **Weitere Informationen**, dann **Trotzdem ausführen**.
3. Wähle die Art der Installation. **Desktop** passt für einen Rechner, an dem du sitzt. **Headless service only** ist für einen kleinen
   Rechner am Teleskop, den du von woanders bedienst.
4. Beantworte, wer sich verbinden darf. Das kannst du später in den Einstellungen ändern.

Für ASCOM-Treiber brauchst du die [ASCOM Platform](https://ascom-standards.org/), für Kameras den Treiber des Herstellers.

## Mac

Die Pakete für den Mac sind neu und noch nicht an einer echten Ausrüstung getestet.

1. Öffne die DMG-Datei und ziehe Ferrosky in den Ordner **Programme**.
2. Öffne Ferrosky. Der Mac meldet, dass er die App nicht auf Schadsoftware prüfen kann, weil das Projekt nicht an Apples
   kostenpflichtigem Entwicklerprogramm teilnimmt. Schließe die Meldung mit **Fertig**.
3. Öffne **Systemeinstellungen > Datenschutz & Sicherheit**, gehe nach unten bis zur Zeile über Ferrosky und wähle **Dennoch öffnen**.
   Bestätige mit deinem Passwort. Der Mac fragt das nur einmal pro Version.

## Debian, Ubuntu, Raspberry Pi OS

Öffne ein Terminal in dem Ordner mit den geladenen Dateien.

```sh
sudo apt install ./ferrosky_*.deb                       # ohne Bildschirm
sudo apt install ./ferrosky_*.deb ./ferrosky-gui_*.deb  # mit Desktop
sudo ferrosky setup
```

`ferrosky setup` startet Ferrosky als Dienst, fragt, wer sich verbinden darf, und zeigt die Adresse und wie du ein Handy oder einen anderen
Rechner anmeldest. Mit Desktop kannst du es auslassen: Dort startet die App Ferrosky selbst.

Es fragt auch, ob eine Montierung oder ein anderes Gerät über INDI läuft, und installiert den INDI-Server mit den Treibern, die du
auswählst, zum Beispiel `indi-eqmod` für HEQ5 und EQ6. Später geht das mit `sudo ferrosky setup --indi indi-eqmod`.

## Arch Linux, CachyOS

```sh
sudo pacman -U ferrosky-*.pkg.tar.zst
sudo ferrosky setup
```

Die Einrichtung kann den INDI-Server installieren. Weitere Treiber liegen im AUR und heißen `libindi-<Name>`, zum Beispiel
`libindi-eqmod`.

## Anderer Linux-Desktop

```sh
chmod +x Ferrosky-*.AppImage
./Ferrosky-*.AppImage
```

Werden Kameras oder Montierungen nicht gefunden, darf dein Benutzer vermutlich nicht auf USB und serielle Anschlüsse zugreifen. Die Pakete
richten das ein. Beim AppImage nimmst du dich selbst in die Gruppen `dialout` (Arch: `uucp`), `plugdev` und `video` auf und meldest dich neu an.

## Hotspot für Linux-Rechner ohne Bildschirm

Ab Version 0.2.60 können die Pakete für Debian, Ubuntu, Raspberry Pi OS und Arch ein eigenes WLAN öffnen, wenn der Rechner nach dem Start kein
bekanntes Netzwerk findet. `sudo ferrosky setup` fragt danach. Einzeln geht es mit:

```sh
sudo ferrosky-hotspot on
```

Der Rechner braucht WLAN und den NetworkManager. Raspberry Pi OS und die üblichen Desktop-Systeme haben ihn, Ubuntu Server und ein schlankes
Debian meist nicht. Alle Befehle stehen in der [Anleitung für den Raspberry Pi](RASPBERRY-PI.de.md#6-draußen-ohne-wlan-der-hotspot).

## Entfernen

Windows: **Einstellungen > Apps**. Mac: Ziehe die App in den Papierkorb. Debian: `sudo apt remove ferrosky`. Arch:
`sudo pacman -R ferrosky`. Deine Bilder, Profile und Einstellungen bleiben.

## Mehr

- [Die erste Nacht mit Ferrosky](HANDSON.de.md)
- [Mehrere Instanzen, Start mit dem Rechner, Einstellungen des Dienstes](SERVICES.md) (englisch)
- [Updates](UPDATES.md) (englisch)
- [Webinterface für Handy und Tablet](WEB.md) (englisch)
