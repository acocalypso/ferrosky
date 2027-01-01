# Ferrosky auf dem Raspberry Pi

Diese Anleitung beginnt mit einer leeren Speicherkarte und endet mit Ferrosky im Browser deines Tablets oder Laptops. Du brauchst
keine Linux-Kenntnisse und am Pi weder Bildschirm noch Tastatur. Plane etwa eine Stunde ein, am besten zu Hause und am Tag.

[English version](RASPBERRY-PI.md) · Andere Rechner: [Ferrosky installieren](INSTALL.de.md)

[1. Einkaufen](#1-was-du-brauchst) · [2. Karte beschreiben](#2-das-betriebssystem-auf-die-karte-schreiben) ·
[3. Verbinden](#3-pi-starten-und-vom-pc-aus-verbinden) · [4. Installieren](#4-ferrosky-installieren) ·
[5. Öffnen](#5-ferrosky-öffnen) · [6. Hotspot](#6-draußen-ohne-wlan-der-hotspot) · [7. Geräte](#7-geräte-anschließen) ·
[8. Ausschalten](#8-ausschalten-und-aktualisieren) · [Probleme](#wenn-etwas-nicht-klappt)

## 1. Was du brauchst

| Teil | Empfehlung |
|---|---|
| Raspberry Pi | Mindestens ein **Pi 4 mit 4 GB** Arbeitsspeicher. Für einen Neukauf: **Pi 5 mit 8 GB** |
| Netzteil | Das offizielle: 27 W für den Pi 5, 15 W für den Pi 4. Schwache Netzteile sind eine häufige Ursache für Kameras, die aussteigen |
| Speicher | Eine microSD-Karte ab 64 GB von einer bekannten Marke. Für viele Aufnahmen besser eine SSD |
| Gehäuse | Eines mit Kühlkörper oder Lüfter |
| Kartenleser | Zum Beschreiben der Karte am PC oder Mac |
| Netzwerkkabel | Nicht nötig, hilft aber, wenn das WLAN nicht gleich klappt |

Am Teleskop kommt der Strom meist aus 12 Volt. Dann brauchst du einen Spannungswandler auf 5 Volt USB-C, der dauerhaft genug liefert:
5 A für den Pi 5, 3 A für den Pi 4. Kühlkamera und Montierung bekommen ihren Strom nicht vom Pi, sie brauchen ihre eigene
Versorgung.

Der Pi 4 merkt sich die Uhrzeit nicht, wenn er ausgeschaltet ist. Der Pi 5 kann es mit einer kleinen Batterie, die es als Zubehör
gibt. Nötig ist sie nicht: Ferrosky merkt eine falsche Uhr und übernimmt auf Wunsch die Zeit von deinem Tablet.

## 2. Das Betriebssystem auf die Karte schreiben

1. Lade auf deinem PC oder Mac den **Raspberry Pi Imager** von [raspberrypi.com/software](https://www.raspberrypi.com/software/) und
   installiere ihn.
2. Stecke die Speicherkarte in den Kartenleser und öffne den Imager. Er führt dich durch die folgenden Seiten, mit **Weiter** geht es
   jeweils zur nächsten. Alles, was auf der Karte ist, wird dabei gelöscht.
3. **Gerät:** Wähle deinen Pi, zum Beispiel Raspberry Pi 5.
4. **Betriebssystem:** Wähle **Raspberry Pi OS (other)** und darin **Raspberry Pi OS Lite (64-bit)**. Lite hat keinen Desktop, der wäre
   hier nur Ballast. Nimm nicht die Version mit 32 Bit und nicht die mit dem Zusatz Legacy.
5. **Speicher:** Wähle deine Karte. Prüfe die Größe, damit du nicht die falsche erwischst.
6. **Anpassung:** Diese Angaben ersparen dir später Bildschirm und Tastatur.

   | Seite | Was du einträgst |
   |---|---|
   | Hostname | `ferrosky` |
   | Lokalisierung | Deine Hauptstadt, zum Beispiel Berlin. Zeitzone und Tastatur ergeben sich daraus. Lass das nicht aus: Ohne Land bleibt das WLAN des Pi aus |
   | Benutzer | Einen Namen in Kleinbuchstaben, zum Beispiel `astro`, und ein Passwort. **Schreib beides auf** |
   | WLAN | Name und Passwort deines WLANs zu Hause |
   | SSH | **SSH aktivieren** einschalten und die Anmeldung mit Passwort wählen |

   SSH ist der Weg, auf dem du dem Pi gleich vom PC aus Befehle gibst.
7. **Schreiben:** Starte das Schreiben und bestätige, dass die Karte gelöscht wird. Das dauert einige Minuten. Danach kannst du die Karte
   herausnehmen.

Je nach Version des Imagers heißen die Seiten etwas anders, die Angaben sind dieselben.

## 3. Pi starten und vom PC aus verbinden

1. Stecke die Karte in den Pi und schließe das Netzteil an.
2. Warte beim ersten Mal etwa fünf Minuten. Der Pi richtet sich ein und startet dabei neu.
3. Öffne am PC ein Fenster für Befehle. Windows: Startmenü, `Terminal` tippen und öffnen (in Windows 10 heißt es `PowerShell`).
   Mac: **Programme > Dienstprogramme > Terminal**.
4. Tippe diese Zeile und drücke Enter. Statt `astro` nimmst du den Benutzernamen aus Schritt 2:

   ```sh
   ssh astro@ferrosky.local
   ```

5. Beim ersten Mal fragt der PC, ob du dem Rechner vertraust. Tippe `yes` und drücke Enter.
6. Gib das Passwort ein. **Beim Tippen siehst du nichts**, auch keine Sternchen. Das ist normal. Drücke Enter.

Steht jetzt etwas wie `astro@ferrosky:~ $` in der Zeile, bist du auf dem Pi. Alle Befehle ab hier gibst du in diesem Fenster ein.

Kopieren geht wie gewohnt. Zum Einfügen klickst du im Windows-Terminal mit der rechten Maustaste, am Mac drückst du `Cmd+V`.

## 4. Ferrosky installieren

1. Bring den Pi auf den neuesten Stand. Das kann zehn Minuten dauern:

   ```sh
   sudo apt update && sudo apt full-upgrade -y
   ```

   Fragt er nach einem Passwort, ist es das von eben.

2. Öffne am PC die [Seite mit den Downloads](https://github.com/acocalypso/ferrosky/releases). Oben steht die neueste Version, zum
   Beispiel 0.2.60. Trage sie in die erste Zeile ein und gib die Zeilen nacheinander ein:

   ```sh
   V=0.2.60
   wget https://github.com/acocalypso/ferrosky/releases/download/v$V/ferrosky_${V}_arm64.deb
   sudo apt install -y ./ferrosky_${V}_arm64.deb
   ```

   Dabei erscheinen zwei Fragen in einem blauen Fenster. Die erste, ob du Ferrosky im Browser bedienen willst, beantwortest du mit
   **Ja**. Die zweite, ob sich KI-Programme verbinden dürfen, im Zweifel mit **Nein**. Mit den Pfeiltasten wählst du aus, mit Enter
   bestätigst du.

3. Starte die Einrichtung:

   ```sh
   sudo ferrosky setup
   ```

   Sie fragt der Reihe nach:

   | Frage | Antwort |
   |---|---|
   | Ferrosky jetzt und künftig mit dem Computer starten? | Ja |
   | Im Browser bedienen? | Ja |
   | Passwort | Denk dir eines mit mindestens 8 Zeichen aus. Damit melden sich dein Tablet und dein PC an |
   | KI-Programme? | Wie du möchtest, im Zweifel Nein |
   | Geräte über INDI? | Ja, wenn du eine Montierung, einen Fokussierer oder anderes Zubehör steuern willst. Danach wählst du die Treiber aus, für HEQ5 und EQ6 zum Beispiel `indi-eqmod` |
   | Eigenes WLAN öffnen, wenn kein bekanntes da ist? | Ja, wenn du auch ohne dein WLAN zu Hause aufnimmst. Siehe [Hotspot](#6-draußen-ohne-wlan-der-hotspot) |

   Am Ende stehen die Adresse von Ferrosky und ein QR-Code im Fenster.

Die Einrichtung kannst du jederzeit noch einmal starten und andere Antworten geben. Das Fenster am PC darfst du jetzt schließen, Ferrosky
läuft auf dem Pi weiter und startet künftig mit ihm.

## 5. Ferrosky öffnen

Dein Tablet, Handy oder PC muss im selben Netzwerk sein wie der Pi.

- **iPad, iPhone, jeder Browser:** Scanne den QR-Code, oder öffne `http://ferrosky.local:7420`. Melde dich mit dem Passwort aus der Einrichtung an.
  Auf dem iPad legst du mit **Teilen > Zum Home-Bildschirm** ein Symbol dafür an.
- **Android:** Der Browser geht genauso. Auf der Seite mit den Downloads gibt es auch eine App (`.apk`).
- **PC oder Mac mit der Desktop-App:** [Installiere Ferrosky](INSTALL.de.md) auch dort, öffne es und wähle **Computer mit Ferrosky suchen
  und anmelden**.

Du kannst die Geräte wechseln und den Browser schließen. Eine laufende Sequenz macht auf dem Pi weiter.

Tippe `http://` mit ein. Manche Browser versuchen sonst `https://`, und dort antwortet Ferrosky nicht.

## 6. Draußen ohne WLAN: der Hotspot

Ab Version 0.2.60 kann der Pi ein eigenes WLAN öffnen. Nach dem Start sucht er etwa eine halbe Minute nach deinem WLAN oder einem Netzwerkkabel. Findet
er nichts, öffnet er den Hotspot. Zu Hause ist der Pi also in deinem WLAN, auf dem Feld hat er sein eigenes.

**Einrichten**, falls du es bei `ferrosky setup` nicht schon getan hast:

```sh
sudo ferrosky-hotspot on
```

Du legst ein Passwort fest und bekommst Name und Adresse angezeigt. Schreib sie auf oder fotografiere sie.

**Draußen verbinden:**

1. Schalte den Pi ein und warte etwa zwei Minuten.
2. Wähle am Tablet in den WLAN-Einstellungen das Netz `Ferrosky-…` und gib das Hotspot-Passwort ein.
3. Dein Tablet meldet, dass es keine Internetverbindung gibt. Das stimmt, bleib trotzdem verbunden.
4. Öffne im Browser `http://10.42.0.1:7420`.
5. Zeigt Ferrosky an, dass die Uhr falsch geht, übernimm die Zeit von deinem Gerät. Ohne richtige Uhrzeit fährt das Teleskop daneben.

Weitere Befehle:

| Befehl | Wirkung |
|---|---|
| `sudo ferrosky-hotspot on --always` | Der Hotspot öffnet sich nach jedem Start, auch zu Hause |
| `sudo ferrosky-hotspot start` | Jetzt öffnen. Bist du über WLAN verbunden, endet diese Verbindung |
| `sudo ferrosky-hotspot stop` | Schließen und wieder ins bekannte WLAN gehen |
| `sudo ferrosky-hotspot off` | Hotspot ganz entfernen |
| `ferrosky-hotspot status` | Zeigt, ob er offen ist. Mit `sudo` davor auch das Passwort |

Ein einmal geöffneter Hotspot bleibt bis zum nächsten Start oder bis `stop` offen, damit deine Verbindung nicht mitten in der Nacht wechselt.
Solange er offen ist, hat der Pi über WLAN kein Internet. Lade den Sternkatalog für das Plate Solving deshalb vorher zu Hause.

**Ein weiteres WLAN eintragen**, zum Beispiel im Garten oder im Verein:

```sh
sudo nmcli --ask device wifi connect "Name des WLANs"
```

## 7. Geräte anschließen

Schließe Kamera, Montierung und Fokussierer per USB an den Pi an, am besten an die blauen Anschlüsse. Reichen sie nicht, nimm einen
USB-Hub mit eigenem Netzteil.

Öffne dann in Ferrosky die Seite **Ausrüstung**. Wie es von dort weitergeht, steht in der
[Anleitung für die erste Nacht](HANDSON.de.md#4-standort-und-teleskop): Standort eintragen, Geräte verbinden, den Sternkatalog laden. Ohne
Teleskop kannst du dort auch mit simulierten Geräten üben.

Wird ein Gerät nicht gefunden, zeigt **Gerät wird nicht gefunden?** auf derselben Seite, was fehlt. ASCOM-Treiber laufen nur unter
Windows. Am Pi laufen Geräte über INDI, über die Bibliotheken der Kamerahersteller oder über Alpaca im Netzwerk.

### Wo die Bilder liegen

- **Auf einem USB-Stick oder einer USB-Platte:** Beantworte bei `sudo ferrosky setup` die Frage nach USB-Sticks mit Ja oder gib später
  `sudo ferrosky-usb on` ein. Solange ein Stick steckt, speichert Ferrosky die Bilder darauf im Ordner `Ferrosky`. Ohne Stick kommen sie
  auf die Speicherkarte. Bevor du den Stick abziehst, schalte den Pi aus oder gib `sudo ferrosky-usb eject` ein.
- **Auf der Speicherkarte:** Du findest sie im Ordner `Ferrosky` in deinem Home-Verzeichnis. Vom PC aus holst du sie mit einem Programm
  wie WinSCP oder FileZilla ab: Protokoll SFTP, Adresse `ferrosky.local`, Benutzer und Passwort wie in Schritt 3.

Einen anderen Ordner trägst du unter **Einstellungen > Bilder speichern** ein. Ist er einmal nicht erreichbar, landen die Bilder auf dem
Stick oder der Speicherkarte, und Ferrosky sagt es dir.

## 8. Ausschalten und aktualisieren

**Ausschalten:** Zieh nicht einfach den Stecker, sonst kann die Speicherkarte beschädigt werden. Beende die Sitzung in Ferrosky und wähle
im Browser auf der Seite **System** ganz unten **Computer ausschalten**. In der Desktop-App steht der Knopf unter **Einstellungen > Neustart und
Ausschalten**. Über SSH geht es mit `sudo poweroff`.

Warte, bis die grüne Lampe nicht mehr blinkt, und trenne erst dann den Strom.

**Aktualisieren:** Ferrosky meldet neue Versionen selbst. Im Browser findest du sie unter **System > Aktualisierung**. Die anderen Programme auf dem Pi
aktualisierst du mit `sudo apt update && sudo apt full-upgrade -y`, am besten nicht kurz vor einer klaren Nacht.

## Wenn etwas nicht klappt

| Problem | Lösung |
|---|---|
| `ferrosky.local` wird nicht gefunden | Warte noch ein paar Minuten. Hilft das nicht, suche in der Oberfläche deines Routers (bei der FRITZ!Box unter Heimnetz) den Rechner `ferrosky` und nimm seine Adresse, zum Beispiel `ssh astro@192.168.178.50` und `http://192.168.178.50:7420` |
| Der Pi ist auch im Router nicht zu sehen | Meist stimmt der Name oder das Passwort des WLANs nicht. Schließe den Pi mit einem Netzwerkkabel an den Router an, oder beschreibe die Karte neu |
| `Permission denied` bei `ssh` | Benutzername oder Passwort ist falsch. Es sind die Angaben aus dem Imager, nicht die vom PC |
| `REMOTE HOST IDENTIFICATION HAS CHANGED` | Das kommt nach dem Neuschreiben der Karte. Tippe am PC `ssh-keygen -R ferrosky.local` und verbinde dich neu |
| `404 Not Found` beim Laden | Die Version gibt es nicht. Vergleiche `V=` mit der Seite der Downloads |
| `syntax error near unexpected token` bei einer `.deb`-Datei | So eine Datei wird installiert, nicht gestartet: `sudo apt install ./ferrosky_${V}_arm64.deb` |
| `does not match system (arm64)` oder `amd64` im Namen der Datei | Das ist das Paket für PCs. Nimm das mit `arm64` |
| `dpkg --print-architecture` zeigt `armhf` | Auf der Karte ist ein 32-Bit-System. Schreibe sie mit Raspberry Pi OS Lite (64-bit) neu |
| `certificate is not yet valid`, oder Plugins lassen sich nicht laden | Die Uhr des Pi geht falsch, `date` zeigt sie. Mit Internet stellt sie sich nach dem Start selbst |
| Der Browser zeigt keine Seite | Steht `http://` davor und `:7420` dahinter? Sonst zeigt `sudo ferrosky setup --status` auf dem Pi, ob das Webinterface an ist |
| Passwort von Ferrosky vergessen | `sudo ferrosky password` auf dem Pi setzt ein neues |
| Der Hotspot erscheint nicht | Warte zwei Minuten. Steckt ein Netzwerkkabel zum Router, bleibt er aus. Den Grund zeigt `journalctl -u ferrosky-hotspot` |
| `ferrosky-hotspot: command not found` | Deine Version ist älter als 0.2.60. Aktualisiere Ferrosky |
| Kamera steigt aus | Prüfe Netzteil und USB-Kabel, und gib der Kamera einen blauen Anschluss am Pi selbst |

Kommst du nicht weiter, melde dich im Forum oder auf [GitHub](https://github.com/acocalypso/ferrosky/issues). Hilfreich sind das Modell
des Pi, die Version von Ferrosky und der genaue Text der Meldung.
